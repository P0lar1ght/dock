// 画布上的三种节点：会话卡、卡片右边自动展开的详情（TODO + 工具 / 应用）、卡片下面的子代理椭圆。
// 节点自己订阅它那一台 store 里这个会话的派生值：流式增量只让这一张卡重画。
// 缩放分级：缩到 FAR_ZOOM 以下只剩放大的字（短名、标题、状态），不画框；往上是完整卡。

import { createContext, memo, useContext, useEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import { Handle, Position, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { ChevronLeft, ChevronRight, Circle, CircleCheck, CircleDot, ListTodo, Maximize2, MessageCircleQuestion, Wrench, X } from "lucide-react";
import { pendingItems, type PendingItem, type SubagentStatus, type ThreadState, type TurnItem } from "dock-core";
import { basename, gatewayStore, type DockStore } from "../../dock/store";
import { calledTool } from "../../components/toolCall";
import { specFor, todoItems, type TodoStatus } from "../../components/tools/specs";
import { formatElapsed } from "../../components/chrome";
import type { CardStatus } from "./hosts";
import { AGENT_H, AGENT_W, CARD_H, CARD_W, DETAIL_H, DETAIL_W } from "./layout";
import { roughLine, RoughShape, seedOf } from "./rough";
import { StampIcon, stampForTool, type StampId } from "./stamps";

/** 缩到这以下换成信号灯。 */
export const FAR_ZOOM = 0.5;

/** Excalidraw 的墨色和选中紫。 */
export const INK = "#1e1e1e";
export const PRIMARY = "#6965db";

// ---- 卡片要的动作（画布给，节点不认识 App） ----

export interface WorkspaceActions {
  /** 设成底部输入框的目标（发给这个会话）。 */
  target: (host: string, sessionId: string) => void;
  /** 进 1D 聊天视图。 */
  open: (host: string, sessionId: string) => void;
  hide: (host: string, sessionId: string, updatedAt: number) => void;
  /** 详情手动展开 / 折叠（盖过「调工具时自动展开」，直到这一轮结束）。 */
  setDetail: (host: string, sessionId: string, open: boolean) => void;
  /** 在 1D 视图里打开一个子代理（`agentId` 为 null = 那个会话本身，翻子代理面板）。 */
  openAgent: (host: string, sessionId: string, agentId: string | null) => void;
}

const noop = () => {};
export const ActionsContext = createContext<WorkspaceActions>({ target: noop, open: noop, hide: noop, setDetail: noop, openAgent: noop });
const useActions = () => useContext(ActionsContext);

// ---- 配色（Excalidraw 色板：描边深色、底用浅色） ----

export const TONES: Record<CardStatus, { label: string; stroke: string; pill: string; text: string; hachure: string | undefined }> = {
  waiting: { label: "等你处理", stroke: "#f08c00", pill: "#fff3bf", text: "#b45309", hachure: "#ffd8a8" },
  running: { label: "正在运行", stroke: "#1971c2", pill: "#d0ebff", text: "#1864ab", hachure: "#a5d8ff" },
  failed: { label: "出错了", stroke: "#e03131", pill: "#ffe3e3", text: "#c92a2a", hachure: "#ffc9c9" },
  done: { label: "刚完成", stroke: "#2f9e44", pill: "#d3f9d8", text: "#2b8a3e", hachure: undefined },
  idle: { label: "空闲", stroke: "#868e96", pill: "#f1f3f5", text: "#495057", hachure: undefined },
};

export const statusColor = (s: CardStatus) => TONES[s].stroke;

/** 主机色：卡片上的短名按主机着色，一眼分得出是哪台。 */
const HOST_COLORS = ["#1971c2", "#0c8599", "#9c36b5", "#e8590c", "#2f9e44", "#c2255c"];
export function hostColor(host: string): string {
  return host === "local" ? HOST_COLORS[0] : HOST_COLORS[1 + (seedOf(host) % (HOST_COLORS.length - 1))];
}

// ---- 这一轮在干嘛 ----

type ToolItem = Extract<TurnItem, { kind: "tool" }>;

/** 卡片 / 详情要的：最近的工具、最近的思考 / 话、第几步、待处理、TODO。按线程对象缓存：没变就是同一个引用。 */
interface Live {
  loaded: boolean;
  startedAt: number | null;
  steps: number;
  tool: ToolItem | null;
  /** 这一轮最近几次工具（新的在前，同一个工具 + 主参数只留最新的）。 */
  tools: ToolItem[];
  /** 最近的一段话：模型在想（reasoning）还是在说（正文）。 */
  say: { kind: "thinking" | "reply"; text: string } | null;
  pending: PendingItem | null;
  todos: { status: TodoStatus; text: string }[];
}

const liveCache = new WeakMap<ThreadState, Live>();

function liveOf(thread: ThreadState): Live {
  const hit = liveCache.get(thread);
  if (hit) return hit;
  const turn = thread.turns[thread.turns.length - 1];
  let steps = 0;
  let tool: ToolItem | null = null;
  let say: Live["say"] = null;
  const tools: ToolItem[] = [];
  const seen = new Set<string>();
  if (turn) {
    for (const it of turn.items) if (it.kind === "tool") steps += 1;
    for (let i = turn.items.length - 1; i >= 0; i--) {
      const it = turn.items[i];
      if (it.kind === "tool") {
        tool ??= it;
        if (tools.length < 3 && it.name !== "todo_write") {
          const k = `${it.name}|${JSON.stringify(it.arguments).slice(0, 120)}`;
          if (!seen.has(k)) {
            seen.add(k);
            tools.push(it);
          }
        }
      } else if (it.kind === "reasoning" && it.text.trim()) say ??= { kind: "thinking", text: it.text };
      else if (it.kind === "text" && it.text.trim()) say ??= { kind: "reply", text: it.text };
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
    tool,
    tools,
    say,
    pending: pendingItems(thread)[0] ?? null,
    todos,
  };
  liveCache.set(thread, live);
  return live;
}

const EMPTY_LIVE: Live = { loaded: false, startedAt: null, steps: 0, tool: null, tools: [], say: null, pending: null, todos: [] };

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

/** 连线的挂点（看不见、不能手拉）：来源线从左进右出，详情从右出，子代理线从底下出。 */
function Anchors() {
  return (
    <>
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="out" isConnectable={false} className={HIDE_HANDLE} />
      <Handle type="source" position={Position.Right} id="detail" isConnectable={false} className={HIDE_HANDLE} style={{ top: 64 }} />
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
  /** 详情现在展开着。 */
  detailOpen: boolean;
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

/** 卡片底色（Excalidraw 的浅色背景板）。 */
const CARD_BG: Record<CardStatus, string> = {
  running: "#f1f8ff",
  waiting: "#fffbe6",
  failed: "#fff5f5",
  done: "#f2fcf4",
  idle: "#ffffff",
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

/** 手绘进度条（TODO 完成了几项）：外框 + 斜线填充到完成的比例。 */
function RoughProgress({ seed, done, total }: { seed: string; done: number; total: number }) {
  const w = 120;
  const h = 10;
  const fill = total ? Math.max(0, Math.min(1, done / total)) : 0;
  return (
    <span className="relative inline-block shrink-0" style={{ width: w, height: h }}>
      {fill > 0 && (
        <span className="absolute inset-y-0 left-0 overflow-hidden" style={{ width: w * fill }}>
          <RoughShape width={w} height={h} seed={seedOf(`${seed}/fill`)} stroke="transparent" strokeWidth={0.1} hachure="#2f9e44" hachureGap={3.5} radius={4} roughness={1.2} />
        </span>
      )}
      <RoughShape width={w} height={h} seed={seedOf(seed)} stroke="#1e1e1e" strokeWidth={1} radius={4} roughness={0.9} />
    </span>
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

function NearCard({ data }: { data: SessionNodeData }) {
  const act = useActions();
  const store = gatewayStore(data.host);
  const live = useLive(store, data.sessionId);
  const goal = useGoal(store, data.sessionId);
  const tone = TONES[data.status];
  const waiting = data.status === "waiting";
  const seed = `${data.host}/${data.sessionId}`;
  const outline = waiting ? { stroke: tone.stroke, strokeWidth: 2.4 } : data.status === "failed" ? { stroke: tone.stroke, strokeWidth: 1.8 } : { stroke: INK, strokeWidth: 1.3 };
  const call = live.tool ? calledTool(live.tool) : null;
  const spec = call && live.tool ? specFor(call.name, call.args, live.tool.output) : null;
  const done = live.todos.filter((t) => t.status === "completed").length;
  const sub = goal ? `目标：${goal}` : data.origin ? `↳ ${data.origin}` : `${basename(data.home) || "日常聊天"} · ${data.preset}`;

  return (
    <div
      className={`sw-swap group relative flex flex-col rounded-[14px] px-4 pb-2.5 pt-3 shadow-[0_6px_18px_rgba(0,0,0,0.05)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: CARD_W, height: CARD_H, background: CARD_BG[data.status] }}
    >
      <RoughShape width={CARD_W} height={CARD_H} seed={seedOf(seed)} {...outline} />
      <span className="sw-hand pointer-events-none absolute -top-[26px] left-1 text-[17px] leading-none" style={{ color: hostColor(data.host) }}>
        {data.mention}
      </span>
      <Anchors />

      {/* 1. 头：手绘小人、标题 + 一行来历、状态 */}
      <div className="relative flex min-w-0 items-start gap-2.5">
        <StampIcon id={AVATARS[data.status]} height={50} className="-mt-1" />
        <div className="min-w-0 flex-1">
          <div className="flex min-w-0 items-center gap-2">
            <span className="min-w-0 flex-1 truncate text-[14.5px] font-semibold text-ink">{data.title || "新对话"}</span>
            <StatusPill status={data.status} />
          </div>
          <div className="mt-0.5 truncate text-[11.5px] text-ink-3" title={sub}>
            {sub}
          </div>
        </div>
      </div>
      <Divider seed={`${seed}/div`} />

      {/* 2. 在想什么 / 说了什么、在调什么工具；有待处理的交互就换成处理条 */}
      <div className="flex min-h-0 flex-1 flex-col gap-1.5">
        {live.pending ? (
          <PendingRow host={data.host} sessionId={data.sessionId} item={live.pending} />
        ) : (
          <>
            <div className="flex min-w-0 items-baseline gap-2">
              <span className="sw-hand w-[54px] shrink-0 text-[14px] leading-none text-ink-4">{live.say?.kind === "reply" ? "reply" : "thinking"}</span>
              <span className="line-clamp-3 min-w-0 flex-1 text-[12px] leading-[1.45] text-ink-2">
                {live.say ? tail(live.say.text, 130) : <span className="text-ink-4">{live.loaded ? "还没有动静" : "点开看对话"}</span>}
              </span>
            </div>
            <div className="flex min-w-0 items-center gap-2">
              <span className="sw-hand w-[54px] shrink-0 text-[14px] leading-none text-ink-4">tools</span>
              {spec && call ? (
                <>
                  <StampIcon id={stampForTool(call.name)} height={18} />
                  <span className="min-w-0 flex-1 truncate text-[12px] text-ink-2">
                    {spec.summary ?? (
                      <>
                        {spec.verb} <span className="font-mono text-[11px] text-ink-3">{spec.detail}</span>
                      </>
                    )}
                  </span>
                </>
              ) : (
                <span className="text-[12px] text-ink-4">这一轮还没调工具</span>
              )}
            </div>
          </>
        )}
      </div>

      {/* 3. 脚：TODO 进度 / 用时、悬停操作、详情开关 */}
      <div className="relative mt-1.5 flex h-6 min-w-0 items-center gap-2 text-[11.5px] text-ink-4">
        {live.todos.length > 0 && !live.pending ? (
          <>
            <RoughProgress seed={`${seed}/todo`} done={done} total={live.todos.length} />
            <span className="tabular-nums">
              {done}/{live.todos.length}
            </span>
          </>
        ) : live.startedAt !== null ? (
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
        <button
          type="button"
          title={data.detailOpen ? "折叠右边的详情" : "展开 TODO 和用到的工具"}
          onClick={(e) => {
            e.stopPropagation();
            act.setDetail(data.host, data.sessionId, !data.detailOpen);
          }}
          className="nodrag nopan motion-colors flex h-6 items-center gap-0.5 rounded-md border border-[#1e1e1e22] bg-white/70 px-1.5 text-[11px] font-medium text-ink-3 hover:border-[#6965db] hover:text-[#6965db]"
        >
          {data.detailOpen ? <ChevronLeft size={12} /> : <ChevronRight size={12} />}
          {data.detailOpen ? "折叠" : "详情"}
        </button>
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

// ---- 详情（卡片右边：TODO + 工具 / 应用） ----

export type DetailNodeData = { host: string; sessionId: string; status: CardStatus; dimmed: boolean };
export type DetailNode = Node<DetailNodeData, "detail">;

function TodoIcon({ status }: { status: TodoStatus }) {
  if (status === "completed") return <CircleCheck size={13} className="shrink-0 text-[#2f9e44]" />;
  if (status === "in_progress") return <CircleDot size={13} className="shrink-0 text-[#1971c2]" />;
  if (status === "awaiting_user") return <MessageCircleQuestion size={13} className="shrink-0 text-[#f08c00]" />;
  return <Circle size={13} className="shrink-0 text-ink-5" />;
}

export const DetailCard = memo(function DetailCard({ data }: NodeProps<DetailNode>) {
  const act = useActions();
  const live = useLive(gatewayStore(data.host), data.sessionId);
  const done = live.todos.filter((t) => t.status === "completed").length;
  // 高度跟内容走（最高 DETAIL_H）：手绘框要知道量出来的高度。
  const [box, setBox] = useState<HTMLDivElement | null>(null);
  const height = useHeight(box);
  return (
    <div
      ref={setBox}
      className={`enter-fade relative flex flex-col gap-2 overflow-hidden rounded-[12px] bg-white/95 p-3 shadow-[0_8px_24px_rgba(0,0,0,0.07)] transition-opacity ${data.dimmed ? "opacity-30" : ""}`}
      style={{ width: DETAIL_W, maxHeight: DETAIL_H }}
    >
      <RoughShape width={DETAIL_W} height={height} seed={seedOf(`${data.sessionId}/detail`)} stroke={INK} strokeWidth={1.2} radius={12} />
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={HIDE_HANDLE} style={{ top: 64 }} />
      <div className="relative flex items-center gap-2">
        <button
          type="button"
          onClick={() => act.setDetail(data.host, data.sessionId, false)}
          className="nodrag nopan motion-colors flex h-6 items-center gap-0.5 rounded-md border border-[#1e1e1e22] px-1.5 text-[11px] font-medium text-ink-2 hover:border-[#6965db] hover:text-[#6965db]"
        >
          <ChevronLeft size={12} />
          折叠
        </button>
        <span className="truncate text-[11px] text-ink-4">模型调用工具时自动展开</span>
      </div>

      {/* TODO 清单 */}
      <section className="relative min-h-0 shrink-0">
        <div className="mb-1 flex items-center gap-1.5 text-[12px] font-semibold text-ink">
          <ListTodo size={13} />
          TODO
          {live.todos.length > 0 && <span className="font-normal text-ink-4">{done}/{live.todos.length}</span>}
        </div>
        {live.todos.length === 0 ? (
          <div className="text-[11.5px] text-ink-4">这个会话还没列计划</div>
        ) : (
          <ul className="flex flex-col gap-0.5">
            {live.todos.slice(0, 4).map((t, i) => (
              <li key={i} className="flex min-w-0 items-center gap-1.5 text-[11.5px]">
                <TodoIcon status={t.status} />
                <span className={`truncate ${t.status === "completed" || t.status === "cancelled" ? "text-ink-4 line-through" : t.status === "in_progress" ? "font-medium text-ink" : "text-ink-2"}`}>
                  {t.text}
                </span>
              </li>
            ))}
            {live.todos.length > 4 && <li className="pl-5 text-[11px] text-ink-4">还有 {live.todos.length - 4} 项</li>}
          </ul>
        )}
      </section>

      {/* 工具 / 应用：这一轮最近用到的，每个一扇小窗 */}
      <section className="relative flex min-h-0 flex-col">
        <div className="mb-1 flex items-center gap-1.5 text-[12px] font-semibold text-ink">
          <Wrench size={13} />
          工具 / 应用
        </div>
        <div className="flex min-h-0 flex-col gap-1.5 overflow-hidden">
          {live.tools.length === 0 ? (
            <div className="text-[11.5px] text-ink-4">这一轮还没调工具</div>
          ) : (
            live.tools.map((t) => <ToolWindow key={t.id} item={t} />)
          )}
        </div>
      </section>
    </div>
  );
});

/** 元素量出来的高度（跟着内容变）。 */
function useHeight(el: HTMLElement | null): number {
  const [h, setH] = useState(0);
  useEffect(() => {
    if (!el) return;
    const ro = new ResizeObserver(() => setH(Math.round(el.offsetHeight)));
    ro.observe(el);
    setH(Math.round(el.offsetHeight));
    return () => ro.disconnect();
  }, [el]);
  return h;
}

/** 一次工具调用的小窗：标题栏（图标、动词、状态）+ 输出的最后两行。 */
function ToolWindow({ item }: { item: ToolItem }) {
  const call = calledTool(item);
  const spec = specFor(call.name, call.args, item.output);
  const lines = item.output.replace(/\n+$/, "").split("\n").filter((l) => l.trim());
  const out = lines.slice(-2).join("\n");
  const state = item.status === "running" ? "#1971c2" : item.status === "failed" ? "#e03131" : "#2f9e44";
  return (
    <div className="shrink-0 overflow-hidden rounded-[8px] border border-[#1e1e1e1f] bg-[#f8f9fa]">
      <div className="flex h-[22px] min-w-0 items-center gap-1.5 border-b border-[#1e1e1e14] bg-white px-2 text-[11px]">
        <StampIcon id={stampForTool(call.name)} height={14} />
        <span className="shrink-0 font-medium text-ink-2">{spec.verb}</span>
        <span className="min-w-0 flex-1 truncate font-mono text-[10.5px] text-ink-4">{spec.summary ?? spec.detail}</span>
        <span className={`size-1.5 shrink-0 rounded-full ${item.status === "running" ? "animate-pulse" : ""}`} style={{ background: state }} />
      </div>
      {out && <pre className="line-clamp-2 whitespace-pre-wrap break-all px-2 py-1 font-mono text-[10.5px] leading-[1.45] text-ink-3">{out}</pre>}
    </div>
  );
}

// ---- 子代理（卡片下面一排手绘椭圆） ----

const AGENT_TONES: Record<SubagentStatus, { stroke: string; bg: string; label: string }> = {
  running: { stroke: "#1971c2", bg: "#e7f5ff", label: "在跑" },
  idle: { stroke: "#868e96", bg: "#ffffff", label: "空闲" },
  completed: { stroke: "#2f9e44", bg: "#ebfbee", label: "完成" },
  failed: { stroke: "#e03131", bg: "#fff5f5", label: "出错" },
  cancelled: { stroke: "#adb5bd", bg: "#f8f9fa", label: "已停" },
};

export const agentColor = (s: SubagentStatus) => AGENT_TONES[s].stroke;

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
        strokeWidth={1.3}
        hachure={data.status === "running" ? "#a5d8ff" : undefined}
        hachureGap={5}
      />
      <Handle type="target" position={Position.Top} id="in" isConnectable={false} className={HIDE_HANDLE} />
      {data.agentId === null ? (
        <span className="relative text-[12px] font-medium text-ink-3">+{data.more}</span>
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
  const outline = <RoughShape width={CARD_W - 28} height={108} seed={seedOf(`${sessionId}/pending`)} stroke="#f08c00" strokeWidth={1.4} radius={10} />;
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

