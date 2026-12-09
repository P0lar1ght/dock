// 画布上的两种节点：主机框（本机 / 远程 Dock）和会话卡。
// 卡片自己订阅它那一台 store 里这个会话的派生值：流式增量只让这一张卡重画。
// 缩放分级：缩到 FAR_ZOOM 以下是「信号灯」（只剩标题、状态色、待处理角标），往上是四段卡。

import { createContext, memo, useContext, useEffect, useState, useSyncExternalStore } from "react";
import { Handle, Position, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { Laptop, Maximize2, Plus, PlugZap, Server, X } from "lucide-react";
import { pendingItems, type PendingItem, type ThreadState, type TurnItem } from "dock-core";
import { basename, gatewayStore, type DockStore } from "../../dock/store";
import { calledTool } from "../../components/toolCall";
import { specFor } from "../../components/tools/specs";
import { formatElapsed } from "../../components/chrome";
import { presetIcon } from "../../components/presetIcon";
import type { SubagentStatus } from "dock-core";
import type { CardStatus } from "./hosts";
import { AGENT_H, AGENT_W, CARD_H, CARD_W } from "./layout";
import { RoughBorder, seedOf } from "./rough";

/** 缩到这以下换成信号灯。 */
export const FAR_ZOOM = 0.65;

// ---- 卡片要的动作（画布给，节点不认识 App） ----

export interface WorkspaceActions {
  select: (host: string, sessionId: string) => void;
  zoom: (host: string, sessionId: string) => void;
  hide: (host: string, sessionId: string, updatedAt: number) => void;
  /** 在这台主机上开新对话：底部输入框换成那台的新对话。 */
  newChat: (host: string) => void;
  connect: (host: string) => void;
  /** 打开一个子代理（`agentId` 为 null = 那个会话的子代理列表）。 */
  openAgent: (host: string, sessionId: string, agentId: string | null) => void;
}

const noop = () => {};
export const ActionsContext = createContext<WorkspaceActions>({
  select: noop,
  zoom: noop,
  hide: noop,
  newChat: noop,
  connect: noop,
  openAgent: noop,
});
const useActions = () => useContext(ActionsContext);

// ---- 配色（同白板的语义色板） ----

const TONES: Record<CardStatus, { label: string; stroke: string; bg: string; text: string }> = {
  waiting: { label: "等你处理", stroke: "#f08c00", bg: "#fff4e6", text: "#b45309" },
  running: { label: "运行中", stroke: "#1971c2", bg: "#e7f5ff", text: "#1864ab" },
  failed: { label: "出错了", stroke: "#e03131", bg: "#fff5f5", text: "#c92a2a" },
  done: { label: "刚完成", stroke: "#2f9e44", bg: "#ebfbee", text: "#2b8a3e" },
  idle: { label: "空闲", stroke: "#868e96", bg: "#ffffff", text: "#495057" },
};

export const statusColor = (s: CardStatus) => TONES[s].stroke;

// ---- 会话卡 ----

export type SessionNodeData = {
  host: string;
  sessionId: string;
  status: CardStatus;
  title: string;
  preset: string;
  presetId: string | null;
  home: string;
  /** 从哪分出来的（「分自〈标题〉· 模型分出 · 空白」）；根会话是 null。 */
  origin: string | null;
  subagents: number;
  updatedAt: number;
  selected: boolean;
};
export type SessionNode = Node<SessionNodeData, "session">;

/** 这一轮在干嘛：最近的工具 / 最近一段话、第几步、待处理的交互。按线程对象缓存：没变就是同一个引用。 */
interface Live {
  loaded: boolean;
  startedAt: number | null;
  steps: number;
  tool: Extract<TurnItem, { kind: "tool" }> | null;
  text: string | null;
  pending: PendingItem | null;
}

const liveCache = new WeakMap<ThreadState, Live>();

function liveOf(thread: ThreadState): Live {
  const hit = liveCache.get(thread);
  if (hit) return hit;
  const turn = thread.turns[thread.turns.length - 1];
  let steps = 0;
  let tool: Live["tool"] = null;
  let text: string | null = null;
  if (turn) {
    for (const it of turn.items) if (it.kind === "tool") steps += 1;
    for (let i = turn.items.length - 1; i >= 0; i--) {
      const it = turn.items[i];
      if (it.kind === "tool") {
        tool = it;
        break;
      }
      if (it.kind === "text" && it.text.trim()) {
        text = it.text;
        break;
      }
    }
  }
  const live: Live = {
    loaded: thread.turns.length > 0,
    startedAt: turn && turn.status === "running" ? turn.startedAt : null,
    steps,
    tool,
    text,
    pending: pendingItems(thread)[0] ?? null,
  };
  liveCache.set(thread, live);
  return live;
}

const EMPTY_LIVE: Live = { loaded: false, startedAt: null, steps: 0, tool: null, text: null, pending: null };

function useLive(store: DockStore | null, id: string): Live {
  return useSyncExternalStore(
    store ? store.subscribe : subscribeNothing,
    () => (store ? liveOf(store.getThread(id)) : EMPTY_LIVE),
  );
}
const subscribeNothing = () => () => {};

/** 一段话的最后一截（去掉 Markdown 记号），卡片上只露两行。 */
function tail(text: string): string {
  const flat = text.replace(/[`*_#>]+/g, "").replace(/\s+/g, " ").trim();
  return flat.length > 140 ? `…${flat.slice(-140)}` : flat;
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

/** 连线的挂点（看不见、不能手拉）：来源线从左进右出，子代理线从底下出。 */
function Anchors() {
  const hide = "!pointer-events-none !min-h-0 !min-w-0 !border-0 !bg-transparent !opacity-0";
  return (
    <>
      <Handle type="target" position={Position.Left} id="in" isConnectable={false} className={hide} />
      <Handle type="source" position={Position.Right} id="out" isConnectable={false} className={hide} />
      <Handle type="source" position={Position.Bottom} id="agents" isConnectable={false} className={hide} />
    </>
  );
}

export const SessionCard = memo(function SessionCard({ data }: NodeProps<SessionNode>) {
  const act = useActions();
  const far = useViewportStore((s) => s.transform[2] < FAR_ZOOM);
  const store = gatewayStore(data.host);
  const live = useLive(store, data.sessionId);
  const tone = TONES[data.status];
  const waiting = data.status === "waiting";
  const border = (
    <RoughBorder
      width={CARD_W}
      height={CARD_H}
      seed={seedOf(`${data.host}/${data.sessionId}`)}
      stroke={tone.stroke}
      strokeWidth={waiting ? 3 : 1.6}
    />
  );
  const ring = data.selected ? "shadow-[0_0_0_3px_rgba(10,132,255,0.35),0_10px_28px_rgba(0,0,0,0.12)]" : "shadow-[0_4px_14px_rgba(0,0,0,0.06)]";

  if (far) {
    return (
      <div
        className={`glass-keep relative flex flex-col justify-center gap-2 rounded-[16px] px-6 transition-shadow ${ring}`}
        style={{ width: CARD_W, height: CARD_H, background: tone.bg }}
      >
        {border}
        <Anchors />
        <div className="line-clamp-2 text-[26px] font-semibold leading-tight text-ink">{data.title || "新对话"}</div>
        <div className="text-[22px] font-semibold" style={{ color: tone.text }}>
          {tone.label}
        </div>
        {waiting && (
          <span className="absolute -right-3 -top-3 flex size-11 items-center justify-center rounded-full border-[3px] border-white bg-[#f08c00] text-[22px] font-bold text-white shadow">
            !
          </span>
        )}
      </div>
    );
  }

  const PresetIcon = presetIcon(data.presetId);
  const call = live.tool ? calledTool(live.tool) : null;
  const spec = call && live.tool ? specFor(call.name, call.args, live.tool.output) : null;
  const ToolIcon = spec?.icon;

  return (
    <div
      className={`group glass-keep relative flex flex-col rounded-[16px] px-4 pb-3 pt-3 transition-shadow ${ring}`}
      style={{ width: CARD_W, height: CARD_H, background: tone.bg }}
    >
      {border}
      <Anchors />
      {/* 1. 顶栏：状态点、标题、悬停出来的放大 / 移出 */}
      <div className="flex h-6 min-w-0 items-center gap-2">
        <span
          className={`size-2.5 shrink-0 rounded-full ${data.status === "running" ? "animate-pulse" : ""}`}
          style={{ background: tone.stroke }}
        />
        <span className="min-w-0 flex-1 truncate text-[14px] font-semibold text-ink">{data.title || "新对话"}</span>
        <div className="nodrag nopan flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
          <button
            type="button"
            title="原地放大（双击卡片也行）"
            onClick={(e) => {
              e.stopPropagation();
              act.zoom(data.host, data.sessionId);
            }}
            className="motion-colors flex size-6 items-center justify-center rounded-md text-ink-4 hover:bg-black/5 hover:text-ink"
          >
            <Maximize2 size={13} />
          </button>
          <button
            type="button"
            title="移出画布（会话照旧在，有新动静会回来）"
            onClick={(e) => {
              e.stopPropagation();
              act.hide(data.host, data.sessionId, data.updatedAt);
            }}
            className="motion-colors flex size-6 items-center justify-center rounded-md text-ink-4 hover:bg-black/5 hover:text-ink"
          >
            <X size={13} />
          </button>
        </div>
      </div>

      {/* 2. 进度：状态、用时、第几步 */}
      <div className="mt-1 flex items-center gap-1.5 text-[12px] font-medium" style={{ color: tone.text }}>
        <span>{tone.label}</span>
        {live.startedAt !== null && (
          <>
            <span className="text-ink-5">·</span>
            <span className="tabular-nums">
              <Ticker since={live.startedAt} />
            </span>
          </>
        )}
        {live.startedAt !== null && live.steps > 0 && (
          <>
            <span className="text-ink-5">·</span>
            <span>第 {live.steps} 步</span>
          </>
        )}
        {/* 开着、还没落盘的页 updatedAt 是占位的最大值：不报时间。 */}
        {live.startedAt === null && data.status !== "waiting" && data.updatedAt <= Date.now() && (
          <span className="font-normal text-ink-4">· {ago(data.updatedAt)}</span>
        )}
      </div>

      {data.origin && (
        <div className="mt-0.5 truncate text-[11.5px] text-ink-4" title={data.origin}>
          ↳ {data.origin}
        </div>
      )}

      {/* 3. 实时动作：待处理的交互 > 最近的工具 > 最近一段话 */}
      <div className="mt-2 min-h-0 flex-1 overflow-hidden text-[12.5px] leading-[1.5] text-ink-2">
        {live.pending ? (
          <PendingRow host={data.host} sessionId={data.sessionId} item={live.pending} />
        ) : waiting ? (
          <span className="text-ink-3">有交互在等你，点开处理</span>
        ) : spec && live.tool ? (
          <div className="flex min-w-0 items-start gap-1.5">
            {ToolIcon && <ToolIcon size={13} className="mt-[3px] shrink-0" style={{ color: spec.iconColor ?? "#868e96" }} />}
            <span className="line-clamp-2 min-w-0 break-all">
              {spec.summary ?? (
                <>
                  <span className="font-medium">{spec.verb}</span> <span className="font-mono text-[11.5px] text-ink-3">{spec.detail}</span>
                </>
              )}
            </span>
          </div>
        ) : live.text ? (
          <span className="line-clamp-3">{tail(live.text)}</span>
        ) : (
          <span className="text-ink-4">{live.loaded ? "还没有动静" : "双击展开对话"}</span>
        )}
      </div>

      {/* 4. 底栏：项目、预设、子代理 */}
      <div className="mt-1 flex min-w-0 items-center gap-1.5 text-[11.5px] text-ink-4">
        <span className="min-w-0 truncate">{basename(data.home) || "日常聊天"}</span>
        <span className="text-ink-5">·</span>
        <PresetIcon size={11} className="shrink-0" />
        <span className="shrink-0">{data.preset}</span>
        {data.subagents > 0 && (
          <>
            <span className="text-ink-5">·</span>
            <span className="shrink-0">{data.subagents} 个子代理</span>
          </>
        )}
      </div>
    </div>
  );
});

// ---- 子代理小卡（挂在会话卡下面那一排） ----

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
  /** `null` = 「还有 N 个」那张。 */
  agentId: string | null;
  role: string;
  description: string;
  status: SubagentStatus;
  doing: string | null;
  /** 「还有 N 个」。 */
  more: number;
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
      className="nodrag glass-keep relative flex items-center gap-1.5 rounded-[10px] px-2 text-left shadow-[0_2px_8px_rgba(0,0,0,0.05)]"
      style={{ width: AGENT_W, height: AGENT_H, background: tone.bg }}
    >
      <RoughBorder width={AGENT_W} height={AGENT_H} seed={seedOf(`${data.sessionId}/${data.agentId ?? "more"}`)} stroke={tone.stroke} strokeWidth={1.2} />
      <Handle type="target" position={Position.Top} id="in" isConnectable={false} className="!pointer-events-none !min-h-0 !min-w-0 !border-0 !bg-transparent !opacity-0" />
      {data.agentId === null ? (
        <span className="w-full text-center text-[12px] font-medium text-ink-3">+{data.more}</span>
      ) : (
        <>
          <span
            className={`size-2 shrink-0 rounded-full ${data.status === "running" ? "animate-pulse" : ""}`}
            style={{ background: tone.stroke }}
          />
          <span className="min-w-0 flex-1 leading-tight">
            <span className="block truncate text-[11.5px] font-medium text-ink">{data.role}</span>
            <span className="block truncate text-[10.5px] text-ink-4">{data.doing ?? tone.label}</span>
          </span>
        </>
      )}
    </button>
  );
});

/** 卡片上直接处理的那条交互：权限直接允许 / 拒绝；提问、表单要放大了答。 */
function PendingRow({ host, sessionId, item }: { host: string; sessionId: string; item: PendingItem }) {
  const act = useActions();
  if (item.kind !== "permission") {
    return (
      <div className="flex flex-col gap-1.5">
        <span className="line-clamp-2 text-ink-2">{item.kind === "question" ? "有问题等你回答" : `${item.server} 要你填一张表`}</span>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            act.zoom(host, sessionId);
          }}
          className="nodrag nopan motion-colors self-start rounded-full bg-[#f08c00] px-3 py-1 text-[12px] font-medium text-white hover:bg-[#e8590c]"
        >
          去处理
        </button>
      </div>
    );
  }
  const resolve = (allow: boolean) => gatewayStore(host)?.resolvePermission(sessionId, allow);
  return (
    <div className="flex flex-col gap-1.5">
      <span className="line-clamp-2 break-all">
        <span className="font-medium text-[#b45309]">{item.toolName}</span> <span className="text-ink-3">{item.summary}</span>
      </span>
      <div className="nodrag nopan flex gap-1.5">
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

// ---- 主机框 ----

export type HostNodeData = {
  host: string;
  name: string;
  where: string | null;
  connected: boolean;
  count: number;
  waiting: number;
  running: number;
  width: number;
  height: number;
};
export type HostNode = Node<HostNodeData, "host">;

const HOST_TONES = {
  local: { stroke: "#1971c2", bg: "rgba(231,245,255,0.55)", text: "#1864ab" },
  remote: { stroke: "#0c8599", bg: "rgba(230,252,245,0.55)", text: "#0b7285" },
  offline: { stroke: "#adb5bd", bg: "rgba(241,243,245,0.5)", text: "#868e96" },
};

export const HostFrame = memo(function HostFrame({ data }: NodeProps<HostNode>) {
  const act = useActions();
  const tone = !data.connected ? HOST_TONES.offline : data.host === "local" ? HOST_TONES.local : HOST_TONES.remote;
  const Icon = data.host === "local" ? Laptop : Server;
  return (
    <div className="relative rounded-[24px]" style={{ width: data.width, height: data.height, background: tone.bg }}>
      <RoughBorder
        width={data.width}
        height={data.height}
        seed={seedOf(`host/${data.host}`)}
        stroke={tone.stroke}
        strokeWidth={1.8}
        radius={24}
        roughness={1.4}
        dashed={!data.connected}
      />
      <div className="vw-host-drag flex h-14 cursor-grab items-center gap-2 px-6 pt-2 active:cursor-grabbing">
        <Icon size={17} style={{ color: tone.text }} />
        <span className="text-[16px] font-semibold" style={{ color: tone.text }}>
          {data.name}
        </span>
        {data.where && <span className="truncate font-mono text-[11.5px] text-ink-4">{data.where}</span>}
        <span className="text-[12px] text-ink-4">
          {data.connected ? (
            <>
              · {data.count} 个会话
              {data.running > 0 && <span className="text-[#1864ab]"> · {data.running} 个在跑</span>}
              {data.waiting > 0 && <span className="font-medium text-[#b45309]"> · {data.waiting} 个等你</span>}
            </>
          ) : (
            "· 未连接"
          )}
        </span>
        <div className="flex-1" />
        {data.connected ? (
          <button
            type="button"
            title="在这台上开新对话：底部输入框换成它的"
            onClick={() => act.newChat(data.host)}
            className="nodrag nopan motion-colors flex h-7 items-center gap-1 rounded-full border border-line-strong bg-white px-3 text-[12px] font-medium text-ink-2 hover:bg-hover"
          >
            <Plus size={12} />
            新会话
          </button>
        ) : (
          <button
            type="button"
            title="连上这台 Dock，把它开着的会话铺开"
            onClick={() => act.connect(data.host)}
            className="nodrag nopan motion-colors flex h-7 items-center gap-1 rounded-full bg-accent px-3 text-[12px] font-medium text-white hover:opacity-90"
          >
            <PlugZap size={12} />
            连接
          </button>
        )}
      </div>
      {data.connected && data.count === 0 && (
        <div className="pointer-events-none absolute inset-x-0 top-[72px] text-center text-[13px] text-ink-4">
          没有开着的会话 · 点「新会话」或直接在下面输入
        </div>
      )}
    </div>
  );
});
