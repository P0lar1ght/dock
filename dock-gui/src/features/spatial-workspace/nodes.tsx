// 画布上的节点：会话（小人 + 名字 + 气泡，不套卡片），和从它分叉出去的 TODO（右）、应用卡（右下：浏览器 / 桌面 / MCP，可折叠）、子代理（下）。
// 节点自己订阅它那一台 store 里这个会话的派生值：流式增量只让这一张卡重画。
// 缩放分级：缩到 FAR_ZOOM 以下只剩放大的字（短名、标题、状态）；往上是小人和气泡。
// 字、颜色、线全从 theme.ts 取（规则见 STYLE.md），这里不另写一套。

import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore, type MouseEvent, type ReactNode } from "react";
import { Handle, NodeResizer, Position, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { ArrowUpRight, Check, ChevronDown, ChevronUp, GitBranch, GripHorizontal, Maximize2, MessageCircleQuestion, Minus, Pencil, RotateCcw, Square, X } from "lucide-react";
import { pendingItems, type PendingItem, type SubagentStatus, type ThreadState, type TurnItem } from "dock-core";
import { basename, GatewayScope, gatewayStore, type DockStore } from "../../dock/store";
import { permissionParts, trustPrompt } from "../../dock/permission";
import { calledTool } from "../../components/toolCall";
import { doingOf, type Doing } from "../../dock/activity";
import { specFor, todoItems, type TodoStatus } from "../../components/tools/specs";
import { formatElapsed } from "../../components/chrome";
import type { CardStatus } from "./hosts";
import { AGENT_H, AGENT_W, APP_H, APP_W, BOARD_H, BOARD_W, BROWSER_H, BROWSER_W, CARD_H, CARD_MIN_H, CARD_MIN_W, CARD_W, CUA_H, EMBED_H, EMBED_W, FOLD_H, FOLD_W, TODO_H, TODO_W } from "./layout";
import { CanvasBrowser } from "./browser";
import { panelFor } from "../registry";
import { ErrorBoundary } from "../../components/ErrorBoundary";
import { CANVAS_PANEL } from "../../components/ToolPanel";
import { roughLine, RoughShape, seedOf } from "./rough";
import { StampIcon, stampForTool } from "./stamps";
import { AGENT_TONES, APP_TONES, CARD_BG, hostColor as hostColorOf, LINE_SOFT, PRIMARY, ROUGHNESS, STROKE, THOUGHT, TODO_TONES, TONES, TYPE, type NoteColor, type ZoneColor } from "./theme";
import { agentPerson, type Person } from "./figure";
import { Actor, TALL } from "./folk/Actor";
import { resultOf, type Result } from "./station/now";
import { placeOf } from "./station/paint";
import { useDesktopFrames, type Side } from "./station/screens";
import { Station } from "./station/Station";
import { HandWrite, PenText } from "./handwrite";
import { forgetDraw, useDraw } from "./pen";
import { withAlpha } from "../../dock/colors";
import { imeComposing } from "../../dock/ime";

export { INK, PRIMARY, TONES } from "./theme";

/** 缩到这以下，纸上的字读不了：工位只画人和一样大东西，名字反着放大。 */
export const MID_ZOOM = 0.45;
/** 缩到这以下只剩字（15%）。 */
export const FAR_ZOOM = 0.15;

// ---- 卡片要的动作（画布给，节点不认识 App） ----

export interface WorkspaceActions {
  /** 设成底部输入框的目标（发给这个会话）。 */
  target: (host: string, sessionId: string) => void;
  /** 进 1D 聊天视图。 */
  open: (host: string, sessionId: string) => void;
  hide: (host: string, sessionId: string, updatedAt: number) => void;
  /** 原地微操：重命名、分叉、停止、归位分叉、定位。 */
  renameSession: (host: string, sessionId: string, title: string) => void;
  forkSession: (host: string, sessionId: string) => void;
  stopSession: (host: string, sessionId: string) => void;
  resetBranches: (host: string, sessionId: string) => void;
  focusSession: (host: string, sessionId: string) => void;
  /** 在 1D 视图里打开一个子代理（`agentId` 为 null = 那个会话本身）。 */
  openAgent: (host: string, sessionId: string, agentId: string | null) => void;
  /**
   * 关掉一张分叉出去的卡（`sig` 变了——有新动静——再出来）。`alsoKeys`：按项目共用的应用卡，
   * 同项目别的会话（卡片键）在画布上「打开」过的这个界面一起收掉。
   */
  closeBranch: (host: string, sessionId: string, branch: string, sig: string, alsoKeys?: string[]) => void;
  /** 拉完一张分叉卡的大小（连同位置，左上角拉会挪位置）。 */
  resizeBranch: (host: string, sessionId: string, branch: string, box: { x: number; y: number; width: number; height: number }) => void;
  /** 折叠 / 展开一张应用卡（连线中点那颗钮、点小标签）。 */
  foldBranch: (host: string, sessionId: string, branch: string, fold: boolean) => void;
  /** 拉完会话的大小（左上角拉会挪位置）。 */
  resizeCard: (host: string, sessionId: string, box: { x: number; y: number; width: number; height: number }) => void;
  /** 分区框（Zone）与空间便签（Note）。 */
  updateZone: (id: string, patch: { title?: string; color?: ZoneColor; x?: number; y?: number; w?: number; h?: number }) => void;
  deleteZone: (id: string) => void;
  tidyZone: (id: string) => void;
  mentionZone: (id: string) => void;
  updateNote: (id: string, patch: { text?: string; color?: NoteColor; x?: number; y?: number; w?: number; h?: number }) => void;
  deleteNote: (id: string) => void;
  insertNoteText: (text: string) => void;
  /** 原地展开/收起 +N 项分叉节点（TODO / 子代理 / 应用）。 */
  toggleExpandFork: (host: string, sessionId: string, kind: "todos" | "agents" | "apps") => void;
  /** 从会话卡右侧拉线连向另一个会话传话。 */
  startWire: (host: string, sessionId: string, client: { x: number; y: number }) => void;
}

const noop = () => {};
export const ActionsContext = createContext<WorkspaceActions>({
  target: noop,
  open: noop,
  hide: noop,
  renameSession: noop,
  forkSession: noop,
  stopSession: noop,
  resetBranches: noop,
  focusSession: noop,
  openAgent: noop,
  closeBranch: noop,
  resizeBranch: noop,
  foldBranch: noop,
  resizeCard: noop,
  updateZone: noop,
  deleteZone: noop,
  tidyZone: noop,
  mentionZone: noop,
  updateNote: noop,
  deleteNote: noop,
  insertNoteText: noop,
  toggleExpandFork: noop,
  startWire: noop,
});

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
          // 按项目共用的应用卡（折叠成小标签时也走这里）：同项目别的会话打开过的一起收掉。
          const sharers = (data as { sharers?: AppSharer[] }).sharers ?? [];
          act.closeBranch(
            data.host,
            data.sessionId,
            data.branch,
            data.sig,
            sharers.map((s) => s.key),
          );
        }}
        className="nodrag nopan motion-colors absolute -right-2 -top-2 z-10 flex size-5 items-center justify-center rounded-full border border-[#1e1e1e33] bg-white text-ink-4 opacity-0 shadow-sm transition-opacity hover:border-[#6965db] hover:text-[#6965db] group-hover/branch:opacity-100"
      >
        <X size={11} />
      </button>
    </div>
  );
}
export const useActions = () => useContext(ActionsContext);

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
  /** 这一轮最近最多 8 条动作，供气泡微型时间线偷窥。 */
  history: Action[];
  pending: PendingItem | null;
  todos: { status: TodoStatus; text: string }[];
  /** 用过的应用（浏览器 / 桌面 / 每个别的 MCP 服务一项），先用的在前：再用一次不换位子。 */
  apps: AppUse[];
  /** 此刻在干什么：小人照着演。 */
  doing: Doing;
  /** 最后一轮失败了：失败原因（没写原因给空串）；没失败是 null。 */
  error: string | null;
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
  /** 最近一次调用的开始时间（放不下时先显示最近用的）。 */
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
  return [...map.values()];
}

const liveCache = new WeakMap<ThreadState, Live>();

export function liveOf(thread: ThreadState): Live {
  const hit = liveCache.get(thread);
  if (hit) return hit;
  const turn = thread.turns[thread.turns.length - 1];
  let steps = 0;
  const history: Action[] = [];
  if (turn) {
    for (const it of turn.items) if (it.kind === "tool") steps += 1;
    for (let i = turn.items.length - 1; i >= 0 && history.length < 8; i--) {
      const it = turn.items[i];
      if (it.kind === "tool" && it.name !== "todo_write") history.push({ kind: "tool", item: it });
      else if (it.kind === "reasoning" && it.text.trim()) history.push({ kind: "thinking", text: it.text });
      else if (it.kind === "text" && it.text.trim()) history.push({ kind: "reply", text: it.text });
    }
  }
  const actions = history.slice(0, 3);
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
    history,
    pending: pendingItems(thread)[0] ?? null,
    todos,
    apps: appsOf(thread),
    error: turn?.status === "failed" ? (turn.error ?? "") : null,
    doing: doingOf(thread),
  };
  liveCache.set(thread, live);
  return live;
}

/** 摘出线程最后一条非空回复（拉线交接上下文用）。 */
export function latestReplyOf(thread: ThreadState): string | null {
  for (let t = thread.turns.length - 1; t >= 0; t--) {
    const items = thread.turns[t].items;
    for (let i = items.length - 1; i >= 0; i--) {
      const it = items[i];
      if (it.kind === "text" && it.text.trim()) return it.text.trim();
    }
  }
  return null;
}

const EMPTY_LIVE: Live = { loaded: false, startedAt: null, steps: 0, actions: [], history: [], pending: null, todos: [], apps: [], error: null, doing: { kind: "idle", text: "", said: 0, since: null, at: null } };

export function useLive(store: DockStore | null, id: string): Live {
  return useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store ? liveOf(store.getThread(id)) : EMPTY_LIVE));
}
const subscribeNothing = () => () => {};

function useGoal(store: DockStore | null, id: string): string | null {
  return useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store ? store.getEnv(id).goal?.summary || null : null));
}

function useResult(store: DockStore | null, id: string): Result | null {
  return useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store ? resultOf(store.getThread(id)) : null));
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
function Anchors({ h = CARD_H }: { h?: number }) {
  return (
    <>
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="out" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="todos" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Bottom} id="agents" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="apps" isConnectable={false} className={HIDE_HANDLE} style={{ top: h - 28 }} />
    </>
  );
}

/**
 * Excalidraw 的选中框：紫色细线 + 四角小方块，套在元素外面一圈。
 * `soft`：没选中、只是输入框的目标（点了空白之后）——一圈淡虚线，没有小方块。
 */
export function SelectionBox({ pad = 8, soft = false }: { pad?: number; soft?: boolean }) {
  if (soft) return <div data-sw-target className="pointer-events-none absolute rounded-[8px] border border-dashed border-[#6965db] opacity-60" style={{ inset: -pad }} />;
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
      className="flex h-[22px] shrink-0 items-center gap-1.5 rounded-full border px-2 text-[12.5px] font-medium"
      style={{ background: tone.pill, color: tone.text, borderColor: withAlpha(tone.stroke, "55") }}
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
  /** 存在拖散 / 关掉的分叉卡（显示「归位分叉」按钮）。 */
  hasCustomBranches?: boolean;
  /** 退出 1D 返回 2D 或群发提及命中时外圈回焦波纹。 */
  returning?: boolean;
  /** 他是谁（figure.ts 按预设 / 来历 / id 认的）；在干什么由对话定，自己演（folk/）。 */
  person: Person;
};
export type SessionNode = Node<SessionNodeData, "session">;

/**
 * 远看：只剩字（短名、标题、状态），没有框——Excalidraw 缩远了也就是一行行手写字。
 * 字号按缩放反着放大，屏幕上始终读得清；字可以比卡片宽（格子留了详情的位置，不会压到邻居）。
 */
function FarText({ data, w, h, selected }: { data: SessionNodeData; w: number; h: number; selected?: boolean }) {
  const tone = TONES[data.status];
  const zoom = useViewportStore((v) => v.transform[2]);
  // 缩到 10% 以下字也跟着变小：不然最小那几档字比卡片间距还大，互相压。
  const px = (screen: number) => Math.round(screen / Math.max(zoom, 0.1));
  return (
    <div className={`sw-swap relative flex flex-col justify-center transition-opacity ${data.dimmed ? "opacity-30" : ""}`} style={{ width: w, height: h }}>
      <Anchors h={h} />
      <div className="relative flex flex-col" style={{ width: Math.max(w, px(260)), gap: px(4) }}>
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
        {(data.targeted || selected) && <SelectionBox pad={px(8)} soft={!selected} />}
      </div>
    </div>
  );
}

export const SessionCard = memo(function SessionCard({ data, width, height, selected, dragging }: NodeProps<SessionNode>) {
  const far = useViewportStore((s) => s.transform[2] < FAR_ZOOM);
  // 大小跟着节点（拉过的 / 正在拉的），没给就是默认。
  const w = width ?? CARD_W;
  const h = height ?? CARD_H;
  return far ? <FarText data={data} w={w} h={h} selected={selected} /> : <SessionFigure data={data} w={w} h={h} selected={selected} dragging={dragging} />;
});

// ---- 会话节点：小人 + 名字 + 一个气泡（不套卡片） ----

/** 名字 + 说明那一块的高（小人脚底到节点底）。 */
const NAME_H = 42;
/** 没在跑时说话的气泡（出错、问你、还没有动作）：在人右边，底边离脚底这么高，尾巴够得着他。 */
const BUBBLE_ABOVE_FEET = 92;
const BUBBLE_H = 80;
/** 气泡里一行字多高、一个字大概多宽（手写 14px）：按气泡大小算露几行、放多少字。 */
const LINE_PX = 19;
const CHAR_PX = 14;
/** 气泡摆在哪、多大（节点坐标）；`lines` = 内容最多几行。会话按节点大小算，子代理用小一号的。 */
type BubbleBox = { x: number; w: number; h: number; lines: number };
/** 等你批准的气泡要放两行命令与按钮，至少这么高。 */
const BUBBLE_H_PENDING = 116;

/** 会话节点里各块的位置：拉大了，气泡跟着变宽变高（多露几行），小人和名字贴着底。 */
function figureLayout(w: number, h: number): { feet: number; tall: number; x: number; box: BubbleBox } {
  const feet = h - NAME_H;
  const place = placeOf(w, feet);
  const bh = Math.max(BUBBLE_H, feet - BUBBLE_ABOVE_FEET);
  // 动词一行 + 上下内边距之外，剩下的按行高能放几行。
  const lines = Math.max(1, Math.floor((bh - 16 - 22) / LINE_PX));
  return { feet, tall: Math.round(place.k * TALL), x: place.px, box: { x: place.bx + 4, w: place.bw, h: bh, lines } };
}
const SESSION_BOX = figureLayout(CARD_W, CARD_H).box;
/** 气泡大概放得下多少字（截断前挑多少句用）。 */
const budgetOf = (box: BubbleBox) => box.lines * Math.max(8, Math.floor((box.w - 24) / CHAR_PX));

/**
 * 一段话里最近的几句（去掉 Markdown 和列表记号）：从句首开始显示，长了尾部截断（CSS line-clamp）。
 * `budget` = 气泡大概放得下的字数：放得下就往前多带几句（节点拉大了多露上下文），至少一句。
 */
export function lastSentence(text: string, budget = 0): string {
  const flat = text
    .replace(/[`*_#>]+/g, "")
    .replace(/^\s*(?:[-•]|\d+[.)])\s+/gm, "")
    .replace(/\s+/g, " ")
    .trim();
  const parts = flat.split(/(?<=[。！？!?；;]|\.\s)/).map((p) => p.trim()).filter(Boolean);
  if (parts.length === 0) return flat;
  let out = parts[parts.length - 1];
  let i = parts.length - 2;
  // 最后一句太短（还在流式写、或者只是「好的。」）：带上前一句。
  if ([...out].length < 8 && i >= 0) out = `${parts[i--]} ${out}`;
  // 放得下就再往前带。
  while (i >= 0 && [...out].length + [...parts[i]].length + 1 <= budget) out = `${parts[i--]} ${out}`;
  return out;
}

/** 路径太长留文件名，中间省掉：`/Users/a/.dock/memory/ws/notes.md` → `…/ws/notes.md`。不是路径的原样返回。 */
export function shortPath(s: string, max = 36): string {
  if (s.length <= max || /\s/.test(s) || !s.includes("/")) return s;
  const parts = s.split("/").filter(Boolean);
  const two = `…/${parts.slice(-2).join("/")}`;
  return two.length <= max ? two : `…/${parts[parts.length - 1]}`;
}

/** 气泡里放什么：手写的动词 + 内容；工具另外写在气泡下面一行。 */
type Speech =
  | { kind: "reply" | "thinking"; verb: string; text: string }
  | { kind: "tool"; verb: string; text: string; item: ToolItem }
  | { kind: "empty"; verb: string; text: string };

function toolSpeech(item: ToolItem): Extract<Speech, { kind: "tool" }> {
  const call = calledTool(item);
  const spec = specFor(call.name, call.args, item.output);
  return { kind: "tool", verb: spec.verb, text: spec.summary ?? shortPath(spec.detail), item };
}

/** 最新的一段话放进气泡；最新的工具调用写成气泡下的注脚（已经在气泡里就不重复）。 */
function speechOf(live: Live, budget = 0): { bubble: Speech; footnote: Extract<Speech, { kind: "tool" }> | null } {
  const text = live.actions.find((a) => a.kind !== "tool") as Extract<Action, { kind: "thinking" | "reply" }> | undefined;
  const tool = live.actions.find((a) => a.kind === "tool") as Extract<Action, { kind: "tool" }> | undefined;
  const latest = live.actions[0];
  if (!latest) return { bubble: { kind: "empty", verb: live.loaded ? "空闲" : "", text: live.loaded ? "这一轮还没有动作" : "点开看对话" }, footnote: null };
  if (text) {
    const bubble: Speech = { kind: text.kind, verb: text.kind === "thinking" ? "思考" : "回复", text: lastSentence(text.text, budget) };
    // 工具比这段话新才写注脚（正在跑的那一步）。
    const newer = tool && live.actions.indexOf(tool) < live.actions.indexOf(text);
    return { bubble, footnote: newer ? toolSpeech(tool.item) : null };
  }
  return { bubble: toolSpeech((latest as Extract<Action, { kind: "tool" }>).item), footnote: null };
}

/** 几小时没动静：坐下喝茶；几天了：睡着。 */
const REST_MS = 3 * 3600_000;
const NAP_MS = 24 * 3600_000;
/** 站在画布上的样子：没在跑的会话按多久没动静分站着、坐着、睡着。 */
function useStanding(live: Live, status: CardStatus, updatedAt: number): Doing {
  const quiet = live.startedAt === null && !live.pending;
  const age = Date.now() - updatedAt;
  const failed = quiet && status === "failed";
  // 状态是「刚完成」但对话还没拉过来的：也算刚干完。
  const kind = !quiet ? null : failed ? "error" : status === "done" ? "done" : age > NAP_MS ? "nap" : age > REST_MS ? "rest" : "idle";
  return useMemo(() => (kind === null ? live.doing : { ...live.doing, kind, since: live.doing.since ?? updatedAt }), [live.doing, kind, updatedAt]);
}

/** 方角气泡的尾巴：从气泡左下角伸向小人的头（先用底色盖住那一段边，再画两条手绘线）。 */
function BubbleTail({ h, stroke, bg, width, seed, dashed, instant = false }: { h: number; stroke: string; bg: string; width: number; seed: string; dashed?: boolean; instant?: boolean }) {
  const base = h - width - 2;
  const d = `M 16 ${base} L -18 ${h + 14} L 40 ${base}`;
  const ref = useRef<SVGSVGElement>(null);
  useDraw(ref, instant ? null : `tail:${seed}`);
  return (
    <svg ref={ref} aria-hidden className="pointer-events-none absolute left-0 top-0 overflow-visible" width={1} height={1}>
      <path d={`${d} Z`} fill={bg} stroke="none" />
      {roughLine(d, seedOf(seed), stroke, width, 0.8).map((p, i) => (
        <path key={i} d={p.d} stroke={p.stroke} strokeWidth={p.strokeWidth} fill="none" strokeLinecap="round" strokeLinejoin="round" strokeDasharray={dashed ? "7 6" : undefined} />
      ))}
    </svg>
  );
}

/** 云朵气泡（思考）的两颗小泡：从小人头上往气泡冒（带错峰呼吸）。 */
function ThoughtDots({ seed, box }: { seed: string; box: BubbleBox }) {
  const k = box.h / BUBBLE_H;
  return (
    <>
      {[
        { x: box.x - 22 * k, y: box.h + 6 * k, r: Math.round(9 * k), delay: "0ms" },
        { x: box.x - 6 * k, y: box.h - 8 * k, r: Math.round(14 * k), delay: "450ms" },
      ].map((d, i) => (
        <span key={i} className="sw-dot-breathe pointer-events-none absolute" style={{ left: d.x, top: d.y, width: d.r, height: d.r, animationDelay: d.delay }}>
          <RoughShape shape="ellipse" width={d.r} height={d.r} seed={seedOf(`${seed}/dot${i}`)} stroke={THOUGHT.stroke} strokeWidth={1.1} roughness={0.6} drawKey={`dot:${seed}:${i}`} />
        </span>
      ))}
    </>
  );
}

function SessionFigure({ data, w, h, selected, dragging }: { data: SessionNodeData; w: number; h: number; selected?: boolean; dragging?: boolean }) {
  const act = useActions();
  const store = gatewayStore(data.host);
  const live = useLive(store, data.sessionId);
  const goal = useGoal(store, data.sessionId);
  // 卡片状态的「出错」只在 GUI 连着时收到结束事件才有；最后一轮失败了，节点照样按出错画。
  const status: CardStatus = data.status === "idle" || data.status === "done" ? (live.error !== null ? "failed" : data.status) : data.status;
  const tone = TONES[status];
  const seed = `${data.host}/${data.sessionId}`;
  const doing = useStanding(live, status, data.updatedAt);
  const { feet, tall, x: standX, box } = figureLayout(w, h);
  const result = useResult(store, data.sessionId);
  // 在跑、又不是停着等你：换成工位。
  const working = live.startedAt !== null && !live.pending;
  const [side, setSide] = useState<Side | null>(null);
  // 拉远了：纸上的字看不清，工位只画人和一样大东西，名字按缩放反着放大。
  const mid = useViewportStore((v) => (v.transform[2] < MID_ZOOM ? Math.round(v.transform[2] * 25) / 25 : 0));
  const big = (screen: number) => (mid ? { fontSize: Math.round(screen / Math.max(mid, 0.12)), lineHeight: 1.15 } : undefined);
  const pending = !!live.pending;
  const [renaming, setRenaming] = useState(false);
  const [titleDraft, setTitleDraft] = useState(data.title || "");
  const titleInputRef = useRef<HTMLInputElement>(null);
  // 一次改名只定稿一次：Esc 之后输入框卸掉时的失焦不提交，回车后的失焦不重复改名。
  const renameSettled = useRef(false);
  useEffect(() => {
    setTitleDraft(data.title || "");
  }, [data.title]);
  useEffect(() => {
    if (!renaming) return;
    renameSettled.current = false;
    const t = window.setTimeout(() => {
      titleInputRef.current?.focus();
      titleInputRef.current?.select();
    }, 15);
    return () => window.clearTimeout(t);
  }, [renaming]);
  const commitRename = () => {
    if (renameSettled.current) return;
    renameSettled.current = true;
    setRenaming(false);
    const next = titleDraft.trim();
    if (next && next !== data.title) act.renameSession(data.host, data.sessionId, next);
  };
  // 等你处理时普通气泡收起：之后回来要重画。
  useEffect(() => {
    if (pending) forgetBubble(seed, "both");
  }, [pending, seed]);
  const sub = goal ? `目标：${goal}` : data.origin ? `↳ ${data.origin}` : `${basename(data.home) || "日常聊天"} · ${data.preset}`;
  const when =
    live.startedAt !== null ? (
      <span className="tabular-nums" style={{ color: tone.text }}>
        <Ticker since={live.startedAt} />
      </span>
    ) : data.updatedAt <= Date.now() ? (
      // 开着、还没落盘的页 updatedAt 是占位的最大值：不报时间。
      <span>{ago(data.updatedAt)}</span>
    ) : null;

  return (
    <div data-pen-group={`s:${seed}`} className={`sw-swap group relative transition-opacity ${data.dimmed ? "opacity-30" : ""}`} style={{ width: w, height: h }}>
      {/* 拉四角调大小：拉大了气泡跟着变大，多露几行 */}
      <NodeResizer
        minWidth={CARD_MIN_W}
        minHeight={CARD_MIN_H}
        color={PRIMARY}
        handleClassName="sw-resize-handle"
        lineClassName="sw-resize-line"
        onResizeEnd={(_e, p) => act.resizeCard(data.host, data.sessionId, p)}
      />
      {!mid && (
        <span className={`pointer-events-none absolute -top-[26px] left-1 ${TYPE.handMention}`} style={{ color: hostColor(data.host) }}>
          <PenText text={data.mention} drawKey={`mention:${seed}`} />
        </span>
      )}

      {/* 2D 原地微操条（选中或悬停显示）：打开 1D / 停止 / 分叉 / 改名 / 归位分叉 / 移出 */}
      <div
        className={`nodrag nopan sw-island absolute -top-[32px] right-0 z-10 flex items-center gap-0.5 rounded-[9px] bg-white px-1 py-0.5 transition-opacity ${
          selected ? "opacity-100" : "opacity-0 group-hover:opacity-100"
        }`}
      >
        <IconBtn title="打开 1D 聊天（双击卡片也行）" onClick={() => act.open(data.host, data.sessionId)}>
          <Maximize2 size={12} />
        </IconBtn>
        {(status === "running" || status === "waiting") && (
          <IconBtn title="停止这一轮" onClick={() => act.stopSession(data.host, data.sessionId)}>
            <Square size={11} />
          </IconBtn>
        )}
        {status !== "running" && (
          <IconBtn title="从这里分叉一个新会话" onClick={() => act.forkSession(data.host, data.sessionId)}>
            <GitBranch size={12} />
          </IconBtn>
        )}
        <IconBtn
          title="重命名标题（双击底部标题也行）"
          onClick={() => {
            setTitleDraft(data.title || "");
            setRenaming(true);
          }}
        >
          <Pencil size={11} />
        </IconBtn>
        {data.hasCustomBranches && (
          <IconBtn title="归位此会话被拖乱/关闭的分叉卡" onClick={() => act.resetBranches(data.host, data.sessionId)}>
            <RotateCcw size={11} />
          </IconBtn>
        )}
        <IconBtn title="移出空间（会话照旧在，有新动静会回来）" onClick={() => act.hide(data.host, data.sessionId, data.updatedAt)}>
          <X size={12} />
        </IconBtn>
      </div>

      <Anchors h={h} />


      {/* 气泡：只放最新的一段；等你处理时换成处理气泡 */}
      {live.pending ? (
        <PendingBubble host={data.host} sessionId={data.sessionId} item={live.pending} seed={seed} box={box} />
      ) : working ? (
        <Station
          host={data.host}
          sessionId={data.sessionId}
          person={data.person}
          cwd={data.home}
          owner={data.host === "local" ? "你的电脑" : `${data.mention.replace(/^@|:[^:]*$/g, "")} 的桌面`}
          w={w}
          feet={feet}
          drawKey={`fig:${seed}`}
          far={mid > 0}
          onSide={setSide}
        />
      ) : mid ? null : status !== "failed" && result?.text ? (
        <ResultNote result={result} fresh={status === "done"} seed={seed} w={w} feet={feet} />
      ) : (
        <SpeechBubble live={live} status={status} seed={seed} box={box} showHistory onOpen={() => act.open(data.host, data.sessionId)} />
      )}
      {working && side && (
        <button
          type="button"
          title={side === "web" ? "展开浏览器，自己来操作" : "展开桌面画面"}
          onClick={(e) => {
            e.stopPropagation();
            act.foldBranch(data.host, data.sessionId, side === "web" ? "app:browser:browser" : "app:cua:cua-driver", false);
          }}
          className="nodrag nopan motion-colors absolute right-2 z-10 flex size-6 items-center justify-center rounded-md border border-[#1e1e1e33] bg-white text-ink-3 opacity-0 shadow-sm transition-opacity hover:text-[#6965db] group-hover:opacity-100"
          style={{ top: feet - 44 }}
        >
          <Maximize2 size={12} />
        </button>
      )}

      {/* 小人站在气泡前面（打字的桌子、放大镜会伸到气泡底下）：在干什么就演什么 */}
      {!working && <Actor person={data.person} doing={doing} height={tall} left={standX} top={feet} drawKey={`fig:${seed}`} held={dragging} hover />}

      {/* 右侧中间「拉线传话」把手：按住拖往另一张会话卡即可交接结论或插入 @提及 */}
      <button
        type="button"
        title="拖线连到另一个会话传话 / 交接结论"
        onPointerDown={(e) => {
          e.stopPropagation();
          e.preventDefault();
          act.startWire(data.host, data.sessionId, { x: e.clientX, y: e.clientY });
        }}
        className={`nodrag nopan motion-colors absolute -right-3 z-20 flex size-6 cursor-crosshair items-center justify-center rounded-full border border-[#d0bfff] bg-white text-[#6965db] shadow-sm transition-all hover:scale-110 hover:bg-[#e0dfff] ${
          selected ? "opacity-100" : "opacity-0 group-hover:opacity-100"
        }`}
        style={{ top: Math.round(h / 2) - 12 }}
      >
        <ArrowUpRight size={13} />
      </button>

      {/* 退回 2D / 群发提及命中时：温和放大的紫色手绘定位波纹 */}
      {data.returning && <div className="sw-return-ring pointer-events-none absolute -inset-3 rounded-[18px] border-2 border-[#6965db]" />}

      {/* 名字 + 一行说明（来历 / 用时 / 子代理）；双击标题原地改名 */}
      <div className="absolute inset-x-0 flex min-w-0 flex-col gap-0.5" style={{ top: feet + 6 }}>
        {renaming ? (
          <input
            ref={titleInputRef}
            value={titleDraft}
            placeholder="新对话"
            onChange={(e) => setTitleDraft(e.target.value)}
            onBlur={commitRename}
            onClick={(e) => e.stopPropagation()}
            onDoubleClick={(e) => e.stopPropagation()}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (imeComposing(e)) return;
              if (e.key === "Enter") commitRename();
              else if (e.key === "Escape") {
                renameSettled.current = true;
                setTitleDraft(data.title || "");
                setRenaming(false);
              }
            }}
            className={`nodrag nopan rounded bg-white/90 px-1 outline-1 outline-[#6965db] ${TYPE.handName}`}
          />
        ) : (
          <span
            onDoubleClick={(e) => {
              e.stopPropagation();
              setTitleDraft(data.title || "");
              setRenaming(true);
            }}
            className={mid ? `line-clamp-2 ${TYPE.handName}` : `truncate ${TYPE.handName}`}
            style={big(15)}
            title={`${data.title || "新对话"}（双击改名）`}
          >
            <PenText text={data.title || "新对话"} drawKey={`title:${seed}`} />
          </span>
        )}
        {/* 拉远了：下面那行小字换成一句状态，和名字一起反着放大。 */}
        {mid > 0 && (
          <span className={`flex items-center gap-2 whitespace-nowrap ${TYPE.handStrong}`} style={{ color: tone.text, ...big(12.5) }}>
            {tone.label}
            <span className="font-normal opacity-70" style={{ color: hostColor(data.host) }}>
              {data.mention}
            </span>
          </span>
        )}
        {/* 在跑时右半边让给脚印（画在工位那张画布上）。 */}
        {!mid && <span className={`flex min-w-0 items-center gap-1 ${TYPE.handMeta}`} style={working ? { maxWidth: Math.max(150, w - 236) } : undefined}>
          <span className="min-w-0 truncate" title={sub}>
            <PenText text={sub} drawKey={`sub:${seed}`} />
          </span>
          {when && <span className="shrink-0">· {when}</span>}
          {data.subagents > 0 && !working && <span className="shrink-0">· {data.subagents} 个子代理在跑</span>}
        </span>}
      </div>
      {(data.targeted || selected) && <SelectionBox soft={!selected} />}
    </div>
  );
}

/** 停下来的会话留在桌上的那张成果单：回复头一两句 + 改了哪些文件、几步、多久。刚做完是绿的，放久了淡下去。 */
function ResultNote({ result, fresh, seed, w, feet }: { result: Result; fresh: boolean; seed: string; w: number; feet: number }) {
  const place = placeOf(w, feet);
  const tone = fresh ? TONES.done : TONES.idle;
  const files = result.files.length;
  const facts = [
    files === 1 ? `改了 ${result.files[0]}` : files > 1 ? `改了 ${files} 个文件` : "",
    result.steps > 0 ? `${result.steps} 步` : "",
    result.took !== null && result.took >= 1000 ? formatElapsed(result.took) : "",
  ].filter(Boolean);
  // 有几行字就多高：一句「好」不占一大块。手写 14px 一个字约 14 宽，字母数字算半个。
  const wide = [...result.text].reduce((n, c) => n + (c.charCodeAt(0) > 0x2e7f ? 14.5 : 7.5), 0);
  const lines = Math.min(fresh ? 3 : 2, Math.max(1, Math.ceil(wide / (place.bw - 30))));
  const h = 24 + lines * 20 + (facts.length ? 22 : 0);
  return (
    <div
      className={`absolute flex flex-col gap-1 rounded-[9px] px-3.5 py-2.5 ${fresh ? "" : "opacity-80"}`}
      style={{ left: place.bx, top: feet - h - 5, width: place.bw, height: h, background: fresh ? tone.bg : CARD_BG }}
      title={result.text}
    >
      <RoughShape width={place.bw} height={h} seed={seedOf(`${seed}/result`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={9} drawKey={`result:${seed}`} />
      <span className={`relative overflow-hidden break-words ${TYPE.handBody}`} style={{ display: "-webkit-box", WebkitBoxOrient: "vertical", WebkitLineClamp: lines }}>
        <PenText text={result.text} drawKey={`rtext:${seed}`} />
      </span>
      {facts.length > 0 && (
        <span className={`relative mt-auto truncate ${TYPE.handMeta}`} style={fresh ? { color: tone.text } : undefined} title={result.files.join("\n")}>
          {fresh ? "✓ " : ""}
          {facts.join(" · ")}
        </span>
      )}
    </div>
  );
}

/** 把某个形状的气泡（连同尾巴 / 小泡）从「见过」里去掉：下次出现由笔重画。 */
function forgetBubble(seed: string, shape: "rect" | "cloud" | "both") {
  if (shape !== "cloud") {
    forgetDraw(`bubble:${seed}:rect`);
    forgetDraw(`tail:${seed}/tail`);
  }
  if (shape !== "rect") {
    forgetDraw(`bubble:${seed}:cloud`);
    forgetDraw(`dot:${seed}:0`);
    forgetDraw(`dot:${seed}:1`);
  }
}

/** 普通气泡：回复 / 工具方角、思考云朵；空闲、没动作的淡一点虚线，出错的红虚线。支持在气泡旁偷窥最近步骤时间线。 */
function SpeechBubble({
  live,
  status,
  seed,
  box = SESSION_BOX,
  showHistory = false,
  onOpen,
}: {
  live: Live;
  status: CardStatus;
  seed: string;
  box?: BubbleBox;
  showHistory?: boolean;
  onOpen?: () => void;
}) {
  const [peek, setPeek] = useState(false);
  const spoken = speechOf(live, budgetOf(box));
  const failed = status === "failed";
  // 出错：气泡写失败原因（没有原因就照旧放最后一段）。
  const bubble: Speech = failed && live.error ? { kind: "reply", verb: "出错", text: live.error } : spoken.bubble;
  const footnote = spoken.footnote;
  const thinking = bubble.kind === "thinking";
  const quiet = !failed && (bubble.kind === "empty" || status === "idle");
  const stroke = failed ? TONES.failed.stroke : thinking ? THOUGHT.stroke : quiet ? TONES.idle.stroke : TONES[status].stroke;
  const bg = failed ? TONES.failed.bg : thinking ? THOUGHT.bg : quiet ? CARD_BG : TONES[status].bg;
  const width = failed ? STROKE.error : STROKE.branch;
  const dashed = quiet || failed;
  const verb = failed ? "出错" : status === "done" && bubble.kind === "reply" ? "完成" : bubble.verb;
  const running = live.startedAt !== null;
  const thoughtPadX = Math.round(box.w * 0.17);
  const thoughtPadTop = box.lines <= 1 ? 8 : box.h <= 92 ? 12 : Math.min(34, Math.round(box.h * 0.17));
  const thoughtPadBottom = box.lines <= 1 ? 8 : box.h <= 92 ? 10 : Math.min(28, Math.round(box.h * 0.14));
  const textLines = thinking
    ? Math.max(box.lines <= 2 ? box.lines : 1, Math.floor((box.h - thoughtPadTop - thoughtPadBottom - (box.lines === 1 ? 18 : 20)) / LINE_PX))
    : box.lines;
  // 换了形状（云朵 ↔ 方角）：另一种忘掉，换回来时笔再画一遍（effect 里：渲染可能被丢弃）。
  useEffect(() => forgetBubble(seed, thinking ? "rect" : "cloud"), [seed, thinking]);
  const canPeek = showHistory && live.history.length > 1;
  return (
    <>
      <div
        // 所有气泡（思考云朵与回复/工具方角气泡）统一左上固定起笔、从左往右书写：
        // 不居中（防止每写一字左半边被往前推），不随换行垂直居中上跳；云朵保留椭圆内接安全边距。
        className={`absolute flex flex-col items-start justify-start text-left ${box.lines === 1 ? "gap-0.5" : "gap-1"} ${
          thinking ? "rounded-[50%]" : `rounded-[12px] px-3 ${box.lines === 1 ? "pt-2 pb-1.5" : box.lines > 2 ? "pt-3 pb-2.5" : "pt-2.5 pb-2"}`
        } ${quiet ? "opacity-70" : ""}`}
        style={{
          left: box.x,
          top: 0,
          width: box.w,
          height: box.h,
          background: bg,
          ...(thinking ? { paddingInline: thoughtPadX, paddingTop: thoughtPadTop, paddingBottom: thoughtPadBottom } : {}),
        }}
      >
        <RoughShape shape={thinking ? "ellipse" : "rect"} width={box.w} height={box.h} seed={seedOf(`${seed}/bubble`)} stroke={stroke} strokeWidth={width} roughness={ROUGHNESS.branch} radius={12} dashed={dashed} drawKey={`bubble:${seed}:${thinking ? "cloud" : "rect"}`} />
        {!thinking && <BubbleTail h={box.h} stroke={stroke} bg={bg} width={width} seed={`${seed}/tail`} dashed={dashed} />}
        {verb && (
          <span className="relative flex w-full items-center justify-start gap-1.5 text-left">
            {bubble.kind === "tool" && <StampIcon id={stampForTool(calledTool(bubble.item).name)} height={15} />}
            <HandWrite text={verb} color={stroke} className={TYPE.handVerb} drawKey={`verb:${seed}`} />
            {running && !quiet && <span className="size-1.5 animate-pulse rounded-full" style={{ background: stroke }} />}
          </span>
        )}
        <span
          className={`relative w-full overflow-hidden break-words text-left ${TYPE.handBody}`}
          style={{ display: "-webkit-box", WebkitBoxOrient: "vertical", WebkitLineClamp: textLines }}
          title={bubble.text}
        >
          <PenText text={bubble.text} drawKey={`body:${seed}`} />
        </span>
        {canPeek && (
          <button
            type="button"
            title="偷窥这一轮前几步动作"
            onClick={(e) => {
              e.stopPropagation();
              setPeek((v) => !v);
            }}
            className="nodrag nopan motion-colors absolute bottom-1 right-1.5 rounded bg-white/85 px-1.5 py-0.5 text-[10px] leading-none text-ink-3 opacity-0 transition-opacity hover:bg-[#e0dfff] hover:text-[#4a47b1] group-hover:opacity-100"
          >
            {peek ? "收起" : `近 ${live.history.length} 步`}
          </button>
        )}
      </div>
      {thinking && <ThoughtDots seed={seed} box={box} />}
      {footnote && !peek && (
        <div className="absolute flex min-w-0 items-center gap-1.5" style={{ left: box.x + 14, top: box.h + 6, width: box.w - 14 }} title={`${footnote.verb} ${footnote.text}`}>
          <StampIcon id={stampForTool(calledTool(footnote.item).name)} height={14} />
          <PenText text={footnote.verb} className={`shrink-0 ${TYPE.handStrong}`} drawKey={`fnv:${seed}`} />
          <span className={`min-w-0 truncate ${TYPE.handBody}`}>
            <PenText text={footnote.text} drawKey={`fnt:${seed}`} />
          </span>
          {footnote.item.status === "running" && <span className="size-1.5 shrink-0 animate-pulse rounded-full" style={{ background: TONES.running.stroke }} />}
          {footnote.item.status === "failed" && <span className="size-1.5 shrink-0 rounded-full" style={{ background: TONES.failed.stroke }} />}
        </div>
      )}
      {peek && (
        <div
          onClick={(e) => e.stopPropagation()}
          className="nodrag nopan nowheel sw-island enter-fade absolute z-30 flex max-h-[190px] flex-col gap-1 overflow-y-auto rounded-[10px] border p-2 text-left"
          style={{ left: box.x, top: box.h + 6, width: box.w, background: CARD_BG, borderColor: stroke }}
        >
          <div className="flex items-center justify-between border-b border-[#f1f3f5] pb-1">
            <span className={TYPE.handLabel}>这一轮最近 {live.history.length} 步</span>
            {onOpen && (
              <button type="button" onClick={onOpen} className="text-[11px] text-[#6965db] hover:underline">
                看完整对话 →
              </button>
            )}
          </div>
          {live.history.map((a, idx) => {
            if (a.kind === "tool") {
              const call = calledTool(a.item);
              const sp = specFor(call.name, call.args, a.item.output);
              return (
                <div key={a.item.id} className="flex items-center gap-1.5 text-[12px]">
                  <StampIcon id={stampForTool(call.name)} height={12} />
                  <span className="shrink-0 font-medium text-ink">{sp.verb}</span>
                  <span className="min-w-0 flex-1 truncate font-mono text-[11.5px] text-ink-3">{sp.summary ?? shortPath(sp.detail)}</span>
                </div>
              );
            }
            return (
              <div key={idx} className="flex items-baseline gap-1.5 text-[12.5px]">
                <span className="shrink-0 font-medium" style={{ color: a.kind === "thinking" ? THOUGHT.stroke : TONES.done.text }}>
                  {a.kind === "thinking" ? "思考" : "回复"}
                </span>
                <span className="min-w-0 flex-1 truncate text-ink-2">{lastSentence(a.text, 50)}</span>
              </div>
            );
          })}
        </div>
      )}
    </>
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
  /** 「还有 N 项」那个（text 为空）；整份做完收成的小标签也用它（一共几项）。 */
  more: number;
  /** 整份做完收成的小标签：`text` 是「4/4 做完」。 */
  finished?: boolean;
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
      title={data.finished ? "展开这份做完的清单" : data.more > 0 ? `在画布原地展开其余 ${data.more} 项` : data.more < 0 ? "收起展开的待办项" : `${tone.label}：${data.text}`}
      onClick={(e) => {
        e.stopPropagation();
        if (data.more !== 0) act.toggleExpandFork(data.host, data.sessionId, "todos");
        else act.open(data.host, data.sessionId);
      }}
      className={`relative flex items-center gap-2 px-2.5 text-left transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={120} minH={26} />
      <RoughShape
        width={w}
        height={h}
        seed={seedOf(`${data.sessionId}/todo/${data.text || data.more}`)}
        drawKey={`todo:${data.host}/${data.sessionId}/${data.branch}`}
        stroke={data.more && !data.finished ? LINE_SOFT : tone.stroke}
        strokeWidth={STROKE.branch}
        roughness={ROUGHNESS.branch}
        radius={8}
        hachure={data.more ? undefined : tone.hachure}
        hachureGap={5}
        dashed={tone.dashed}
      />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      {data.finished ? (
        <>
          <span className="relative flex w-3.5 justify-center">
            <TodoMark status="completed" />
          </span>
          <span className={`relative min-w-0 flex-1 truncate ${TYPE.handLabel}`} style={{ color: tone.stroke }}>
            {data.text}
          </span>
          <ChevronDown size={13} className="relative shrink-0 text-ink-4" />
        </>
      ) : data.more ? (
        <span className={`relative ${TYPE.handLabel}`}>{data.more > 0 ? `+${data.more} 项（点此展开）` : "收起"}</span>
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
  /** 带界面的 MCP App：它的面板 kind（`mcp-app:<server>:<uri>`），卡片里直接挂那个界面。 */
  panel: string | null;
  /**
   * 带界面的 App 按项目一份（同主机 + 同目录 + 同界面）：画布上只挂一张，挂在一个会话下面，
   * 同项目别的用过它的会话列在这里，各连一条线过来。`use` 是合起来的调用次数 / 最近调用。
   */
  sharers?: AppSharer[];
  /** 界面自己发起的调用、上下文记在哪个会话上（最近在用它的那个）；不给 = 挂着的会话。 */
  activeSessionId?: string;
  /** 折叠成小标签（连线中点的钮切换）。 */
  folded: boolean;
};
export type AppNode = Node<AppNodeData, "app">;
/** 共用一张应用卡的别的会话：连线从它的会话卡出来。 */
export type AppSharer = { key: string; nodeId: string; running: boolean };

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
  const name = use.kind !== "mcp" ? tone.label : use.server === "canvas" ? "画布" : use.server;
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
  const live = useDesktopFrames(host, sessionId, img);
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
  // 折叠 / 展开：另一种形态忘掉，切回来时笔再画一遍（effect 里：渲染可能被丢弃）。
  const cardKey = cardKeyOf(data);
  const foldKey = foldKeyOf(data);
  useEffect(() => {
    if (use) forgetDraw(data.folded ? cardKey : foldKey);
  }, [use, data.folded, cardKey, foldKey]);
  if (!use) {
    return (
      <Closable data={data}>
        <button
          type="button"
          title={data.more > 0 ? `在画布原地展开其余 ${data.more} 个应用` : "收起多余应用"}
          onClick={(e) => {
            e.stopPropagation();
            act.toggleExpandFork(data.host, data.sessionId, "apps");
          }}
          className={`relative flex items-center justify-center ${data.dimmed ? "opacity-30" : ""}`}
          style={{ width: 96, height: 40 }}
        >
          <RoughShape width={96} height={40} seed={seedOf(`${data.sessionId}/apps/more`)} stroke={LINE_SOFT} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={8} />
          <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
          <span className={`relative ${TYPE.handLabel}`}>{data.more > 0 ? `+${data.more} 个` : "收起"}</span>
        </button>
      </Closable>
    );
  }
  if (data.folded) return <FoldedApp data={data} use={use} />;
  if (use.kind === "browser") return <BrowserBranch data={data} use={use} w={width ?? BROWSER_W} h={height ?? BROWSER_H} />;
  if (data.panel) {
    const board = data.panel === CANVAS_PANEL;
    return <EmbedBranch data={data} use={use} kind={data.panel} w={width ?? (board ? BOARD_W : EMBED_W)} h={height ?? (board ? BOARD_H : EMBED_H)} />;
  }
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
        <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/app/${use.kind}/${use.server}`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={10} drawKey={cardKeyOf(data)} />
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

/** 应用卡 / 它折叠成的小标签各自的画笔 key：切过去时把另一个忘掉，切回来再画一遍。 */
const cardKeyOf = (d: AppNodeData) => `app:${d.host}/${d.sessionId}/${d.branch}`;
const foldKeyOf = (d: AppNodeData) => `fold:${d.host}/${d.sessionId}/${d.branch}`;

/**
 * 折叠起来的应用：一个小标签（手绘图标 + 名字 + 次数 + 在跑 / 出错点），点它展开。
 * 浏览器 / 桌面的实时画面跟着卸下，不再占连接。
 */
function FoldedApp({ data, use }: { data: AppNodeData; use: AppUse }) {
  const act = useActions();
  const tone = APP_TONES[use.kind];
  return (
    <Closable data={data}>
      <button
        type="button"
        title="展开"
        onClick={(e) => {
          e.stopPropagation();
          act.foldBranch(data.host, data.sessionId, data.branch, false);
        }}
        className={`relative flex items-center rounded-[8px] bg-white px-2 transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
        style={{ width: FOLD_W, height: FOLD_H }}
      >
        <RoughShape width={FOLD_W} height={FOLD_H} seed={seedOf(`${data.sessionId}/fold/${data.branch}`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={8} hachure={use.running ? tone.soft : undefined} hachureGap={5} drawKey={foldKeyOf(data)} />
        <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
        <div className="min-w-0 flex-1">
          <AppHead use={use} />
        </div>
      </button>
    </Closable>
  );
}

/**
 * 带界面的 MCP App 卡（白板这类）：卡片里挂的就是那个 App 的界面（和经典右侧面板同一个组件，
 * 面板自带的头栏藏掉，换成画布的手绘头），能直接在里面画、改；同一项目里 Agent 的调用照样送进来。
 * 只有头上一条是拖手，里面 nodrag / nopan / nowheel 留给界面。
 */
function EmbedBranch({ data, use, kind, w, h }: { data: AppNodeData; use: AppUse; kind: string; w: number; h: number }) {
  const act = useActions();
  const Panel = panelFor(kind)?.Panel;
  const sharers = data.sharers ?? [];
  const close = () =>
    act.closeBranch(
      data.host,
      data.sessionId,
      data.branch,
      data.sig,
      sharers.map((s) => s.key),
    );
  const tone = APP_TONES.mcp;
  return (
    <div
      className={`relative flex flex-col gap-1.5 rounded-[12px] bg-white p-2 shadow-[0_8px_24px_rgba(0,0,0,0.07)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: w, height: h }}
    >
      <Resizer data={data} minW={320} minH={240} />
      <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/embed/${kind}`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={12} drawKey={cardKeyOf(data)} />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <div className="flex items-center gap-1 px-1">
        <div className="min-w-0 flex-1">
          <AppHead
            use={use}
            drag
            extra={
              <>
                <GripHorizontal size={13} className="text-ink-5" />
                {sharers.length > 0 && (
                  <span title="同一项目的会话共用这一个界面" className={TYPE.meta}>
                    {sharers.length + 1} 个会话 ·
                  </span>
                )}
              </>
            }
          />
        </div>
        <button
          type="button"
          title="折叠成小标签"
          onClick={() => act.foldBranch(data.host, data.sessionId, data.branch, true)}
          className="nodrag nopan motion-colors flex size-5 shrink-0 items-center justify-center rounded text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          <Minus size={12} />
        </button>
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
        {Panel ? (
          <GatewayScope host={data.host}>
            <ErrorBoundary label={use.server} resetKey={kind} onClose={close}>
              <Panel kind={kind} sessionId={data.activeSessionId ?? data.sessionId} onClose={close} lead={null} controls={null} />
            </ErrorBoundary>
          </GatewayScope>
        ) : null}
      </div>
    </div>
  );
}

/**
 * 浏览器卡：画布样式的浏览器（browser.tsx：实时画面、地址栏、接手操作、标签页），能直接点能打字；
 * 只有头上那条是拖手（nodrag / nopan / nowheel 把里面的指针、滚轮都留给网页）。
 * 不挂经典的浏览器面板：它的标签栏是窗口拖手，挂进来一拖就拖动整个窗口。
 * 哪台主机上的会话都直接挂真浏览器：面板包在 `GatewayScope` 里，连的是那台，不用切前台。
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
      <RoughShape width={w} height={h} seed={seedOf(`${data.sessionId}/browser`)} stroke={tone.stroke} strokeWidth={STROKE.branch} roughness={ROUGHNESS.branch} radius={12} drawKey={cardKeyOf(data)} />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <div className="flex items-center gap-1 px-1">
        <div className="min-w-0 flex-1">
          <AppHead use={use} drag extra={<GripHorizontal size={13} className="text-ink-5" />} />
        </div>
        <button
          type="button"
          title="折叠成小标签"
          onClick={() => act.foldBranch(data.host, data.sessionId, data.branch, true)}
          className="nodrag nopan motion-colors flex size-5 shrink-0 items-center justify-center rounded text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          <Minus size={12} />
        </button>
        <button
          type="button"
          title="关掉这张卡"
          onClick={() => act.closeBranch(data.host, data.sessionId, data.branch, data.sig)}
          className="nodrag nopan motion-colors flex size-5 shrink-0 items-center justify-center rounded text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          <X size={12} />
        </button>
      </div>
      {/* 画布自己的浏览器外壳（browser.tsx）：没有窗口拖手，拖卡片只走上面这条头。 */}
      <div className="nodrag nopan nowheel relative flex min-h-0 flex-1 flex-col">
        <GatewayScope host={data.host}>
          <CanvasBrowser sessionId={data.sessionId} />
        </GatewayScope>
      </div>
    </div>
  );
}

// ---- 子代理（会话下面一排小一号的小孩，虚线牵着；和会话节点同一套手写字） ----

export type AgentNodeData = BranchData & {
  /** `null` = 「还有 N 个」那个。 */
  agentId: string | null;
  role: string;
  description: string;
  status: SubagentStatus;
  doing: string | null;
  /** 最近一条发给它的话（连线上写）。 */
  message: string | null;
  /** 「还有 N 个」。 */
  more: number;
  dimmed: boolean;
};
export type AgentNode = Node<AgentNodeData, "agent">;

/** 子代理节点里的气泡：小一号、内容一行；小孩站在左下。 */
const AGENT_BOX: BubbleBox = { x: 50, w: AGENT_W - 50, h: 56, lines: 1 };
const AGENT_FEET = 104;
/** 大人的高；子代理都矮一截（figure.ts 的 size）。 */
const AGENT_FIGURE_H = 84;
const AGENT_X = 25;
/** 子代理的状态 → 他在干什么（在跑的看他自己的对话）。 */
const AGENT_DOING: Record<Exclude<SubagentStatus, "running">, Doing["kind"]> = { idle: "idle", completed: "done", failed: "error", cancelled: "rest" };

/** 子代理状态 → 画气泡用的会话状态（停了的当空闲画）。 */
const AGENT_AS_CARD: Record<SubagentStatus, CardStatus> = { running: "running", completed: "done", failed: "failed", idle: "idle", cancelled: "idle" };

/** 子代理自己的对话（store 里实时攒的）；还没有就拉一次历史。 */
function useAgentLive(host: string, sessionId: string, agentId: string | null): Live {
  const store = gatewayStore(host);
  const sub = useSyncExternalStore(store ? store.subscribe : subscribeNothing, () => (store && agentId ? (store.getSubagents(sessionId).byId[agentId] ?? null) : null));
  const complete = sub?.complete ?? true;
  useEffect(() => {
    if (store && agentId && !complete) void store.loadSubagentHistory(sessionId, agentId);
  }, [store, sessionId, agentId, complete]);
  return sub ? liveOf(sub.thread) : EMPTY_LIVE;
}

export const AgentCard = memo(function AgentCard({ data, width, height, dragging }: NodeProps<AgentNode>) {
  const w = width ?? AGENT_W;
  const h = height ?? AGENT_H;
  const act = useActions();
  const tone = AGENT_TONES[data.status];
  const live = useAgentLive(data.host, data.sessionId, data.agentId);
  const person = agentPerson(data.role, `${data.sessionId}/${data.agentId}`);
  const doing = useMemo<Doing>(() => {
    if (data.status !== "running") return { ...live.doing, kind: AGENT_DOING[data.status] };
    return live.doing.kind === "idle" || live.doing.kind === "done" ? { ...live.doing, kind: "listen" } : live.doing;
  }, [live.doing, data.status]);
  const open = (e: MouseEvent) => {
    e.stopPropagation();
    act.openAgent(data.host, data.sessionId, data.agentId);
  };
  if (data.agentId === null) {
    return (
      <Closable data={data}>
        <button
          type="button"
          title={data.more > 0 ? `在画布原地展开其余 ${data.more} 个子代理` : "收起多余子代理"}
          onClick={(e) => {
            e.stopPropagation();
            act.toggleExpandFork(data.host, data.sessionId, "agents");
          }}
          className={`relative flex items-center ${data.dimmed ? "opacity-30" : ""}`}
          style={{ width: 96, height: 40 }}
        >
          <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
          <span className={`relative ${TYPE.handStrong}`}>{data.more > 0 ? `+${data.more} 个` : "收起"}</span>
        </button>
      </Closable>
    );
  }
  const steps = live.actions.length ? live.steps : 0;
  const meta = [data.description, tone.label, steps > 0 ? `第 ${steps} 步` : ""].filter(Boolean).join(" · ");
  return (
    <Closable data={data}>
      <div
        role="button"
        tabIndex={0}
        onKeyDown={(e) => {
          if (e.key !== "Enter" && e.key !== " ") return;
          e.preventDefault();
          e.stopPropagation();
          act.openAgent(data.host, data.sessionId, data.agentId);
        }}
        data-pen-group={`a:${data.sessionId}/${data.agentId}`}
        title={`${data.role}（${tone.label}）${data.description ? `：${data.description}` : ""} · 点开看它的对话`}
        onClick={open}
        className={`relative cursor-pointer transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
        style={{ width: w, height: h }}
      >
        <Resizer data={data} minW={180} minH={120} />
        <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
        <SpeechBubble live={live} status={AGENT_AS_CARD[data.status]} seed={`${data.sessionId}/${data.agentId}`} box={{ ...AGENT_BOX, w: w - AGENT_BOX.x }} />
        <div className={data.status === "cancelled" ? "opacity-50" : ""}>
          <Actor person={person} doing={doing} height={AGENT_FIGURE_H} left={AGENT_X} top={AGENT_FEET} drawKey={`fig:${data.sessionId}/${data.agentId}`} held={dragging} desk={false} hover />
        </div>
        <div className="absolute inset-x-0 flex min-w-0 flex-col" style={{ top: AGENT_FEET + 4 }}>
          <span className={`truncate ${TYPE.handStrong}`}>
            <PenText text={data.role} drawKey={`role:${data.sessionId}/${data.agentId}`} />
          </span>
          <span className={`truncate ${TYPE.handMeta}`} style={data.status === "running" || data.status === "failed" ? { color: tone.stroke } : undefined} title={meta}>
            <PenText text={meta} drawKey={`meta:${data.sessionId}/${data.agentId}`} />
          </span>
        </div>
      </div>
    </Closable>
  );
});

/** 等你处理的气泡：权限直接允许 / 始终允许 / 拒绝（支持展开完整命令）；提问、表单展示摘要并支持去处理。跳过描框隐藏，按钮立即可点。 */
function PendingBubble({ host, sessionId, item, seed, box }: { host: string; sessionId: string; item: PendingItem; seed: string; box: BubbleBox }) {
  const act = useActions();
  const tone = TONES.waiting;
  const permission = item.kind === "permission";
  const h = permission ? Math.max(BUBBLE_H_PENDING, box.h) : Math.max(92, box.h);
  // 要不要信任项目自带的配置：它要跑什么得先看见，一上来就展开，也没有「始终」。
  const trust = item.kind === "permission" && trustPrompt(item.toolName, item.summary) !== null;
  const [expanded, setExpanded] = useState(trust);

  // 待处理变化时收起详情。
  useEffect(() => {
    setExpanded(trust);
  }, [item.id, trust]);

  const outline = (
    <>
      <RoughShape width={box.w} height={h} seed={seedOf(`${seed}/pending`)} stroke={tone.stroke} strokeWidth={STROKE.emphasis} roughness={ROUGHNESS.branch} radius={12} />
      <BubbleTail h={h} stroke={tone.stroke} bg={tone.bg} width={STROKE.emphasis} seed={`${seed}/pending-tail/${item.id}`} instant />
    </>
  );
  const frame = "absolute flex flex-col justify-center gap-1 rounded-[12px] px-3";
  if (!permission) {
    const preview =
      item.kind === "question"
        ? item.questions[0]?.question || "需要你回答一个问题"
        : item.message || item.heading || "需要你确认或填写信息";
    return (
      <div className={frame} style={{ left: box.x, top: 0, width: box.w, height: h, background: tone.bg }}>
        {outline}
        <span className="relative flex items-center gap-2">
          <HandWrite text={item.kind === "question" ? "有问题问你" : "要你填表"} color={tone.text} className={TYPE.handVerb} drawKey={`pverb:${seed}:${item.id}`} />
          <span className={`min-w-0 truncate ${TYPE.handMeta}`}>{item.kind === "question" ? (item.questions.length > 1 ? `共 ${item.questions.length} 题` : "") : item.server}</span>
        </span>
        <span className={`relative line-clamp-1 break-all ${TYPE.handBody}`} title={preview}>
          {preview}
        </span>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            act.open(host, sessionId);
          }}
          className={`nodrag nopan motion-colors relative self-start rounded-full bg-[#f08c00] px-3 py-1 ${TYPE.handButton} text-white hover:bg-[#e8590c]`}
        >
          去处理
        </button>
      </div>
    );
  }
  const { main, note } = permissionParts(item.summary);
  const hasDetail = main.length > 26 || main.includes("\n") || !!note;
  const resolve = (allow: boolean, always = false) => gatewayStore(host)?.resolvePermission(sessionId, allow, always);
  return (
    <div className={frame} style={{ left: box.x, top: 0, width: box.w, height: h, background: tone.bg }}>
      {outline}
      <span className="relative flex min-w-0 items-center gap-1.5">
        <HandWrite text="请求批准" color={tone.text} className={TYPE.handVerb} drawKey={`pverb:${seed}:${item.id}`} />
        <span className={`min-w-0 flex-1 truncate ${TYPE.handStrong}`}>{item.toolName}</span>
        {hasDetail && (
          <button
            type="button"
            title={expanded ? "收起完整命令" : "查看完整命令与说明"}
            onClick={(e) => {
              e.stopPropagation();
              setExpanded((v) => !v);
            }}
            className="nodrag nopan motion-colors flex size-5 shrink-0 items-center justify-center rounded text-[#b45309] hover:bg-[#ffd8a8]/60"
          >
            {expanded ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
          </button>
        )}
      </span>
      <span className={`relative line-clamp-2 break-all ${TYPE.mono}`} title={item.summary}>
        {main}
      </span>
      <div className="nodrag nopan relative flex flex-wrap items-center gap-1">
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            resolve(false);
          }}
          className={`motion-colors rounded-full border border-[#ffc9c9] bg-white px-2.5 py-1 ${TYPE.handButton} text-[#c92a2a] hover:bg-[#fff5f5]`}
        >
          拒绝
        </button>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            resolve(true, false);
          }}
          className={`motion-colors rounded-full bg-[#2f9e44] px-2.5 py-1 ${TYPE.handButton} text-white hover:bg-[#2b8a3e]`}
        >
          允许
        </button>
        {!trust && (
          <button
            type="button"
            title={`本会话内「${item.toolName}」始终允许`}
            onClick={(e) => {
              e.stopPropagation();
              resolve(true, true);
            }}
            className={`motion-colors rounded-full border border-[#8ce99a] bg-white px-2.5 py-1 ${TYPE.handButton} text-[#2b8a3e] hover:bg-[#ebfbee]`}
          >
            始终
          </button>
        )}
      </div>
      {expanded && (
        <div
          onClick={(e) => e.stopPropagation()}
          className="nodrag nopan nowheel sw-island enter-fade absolute inset-x-0 z-30 flex max-h-[180px] flex-col gap-1.5 overflow-y-auto rounded-[10px] border p-2.5 text-left"
          style={{ bottom: h + 6, background: CARD_BG, borderColor: tone.stroke }}
        >
          <pre className="whitespace-pre-wrap break-all font-mono text-[12px] leading-[1.45] text-ink">{trust ? item.summary : main}</pre>
          {note && !trust && <div className="border-t border-[#f1f3f5] pt-1 text-[12.5px] leading-[1.4] text-ink-3">{note}</div>}
        </div>
      )}
    </div>
  );
}
