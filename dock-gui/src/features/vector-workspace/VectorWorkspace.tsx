// 矢量工作台：把「会话列 + 右栏」换成一张无限画布。每台 Dock（本机 / 远程）是一个主机框，
// 开着 / 在跑 / 在等你的会话是框里的卡片；底部固定一个输入框：选了卡片就是那个会话的输入区，
// 没选就是新对话（在哪跑 / 项目 / 预设）。双击卡片原地放大成完整会话，Esc 缩回。
//
// 数据全来自 GUI 现有的 gateways.ts（每台一份 DockStore），不改 dock.1、不改网关。
// 选中 / 放大别的主机上的会话时，前台网关切过去（输入区、会话区都按前台 store 画）。

import "@xyflow/react/dist/base.css";
import "./vector.css";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Background,
  BackgroundVariant,
  MiniMap,
  ReactFlow,
  ReactFlowProvider,
  useNodesInitialized,
  useReactFlow,
  useViewportStore,
  type Edge,
  type NodeChangeset,
  type NodeMouseHandler,
  type OnNodeDrag,
} from "@xyflow/react";
import type { Lineage } from "dock-core";
import { LayoutGrid, Minus, Plus, Scan, X } from "lucide-react";
import type { SessionSummary } from "../../model";
import { focusGateway, gatewayStore, openGateway, store, useGatewayId } from "../../dock/store";
import { TrafficLights } from "../../components/chrome";
import type { WorkspaceModeProps } from "../registry";
import { statusOf, useAgents, useHosts, visibleSessions, type AgentChip, type Host } from "./hosts";
import {
  AGENT_GAP,
  AGENT_MAX,
  AGENT_W,
  CARD_H,
  CARD_W,
  cardKey,
  frameSize,
  loadLayout,
  placeCards,
  placeHosts,
  saveLayout,
  type Layout,
} from "./layout";
import {
  ActionsContext,
  AgentCard,
  agentColor,
  HostFrame,
  SessionCard,
  statusColor,
  type AgentNode,
  type HostNode,
  type SessionNode,
  type WorkspaceActions,
} from "./nodes";

const NODE_TYPES = { host: HostFrame, session: SessionCard, agent: AgentCard };
type AnyNode = HostNode | SessionNode | AgentNode;

const HIDDEN_KEY = "dock-gui.vectorWorkspace.hidden";
const loadHidden = (): Record<string, number> => {
  try {
    return JSON.parse(localStorage.getItem(HIDDEN_KEY) ?? "{}") ?? {};
  } catch {
    return {};
  }
};

/** 底部输入框占掉的高度：全景时让开。 */
const HUD_SPACE = 220;
const FIT = {
  padding: { top: "48px", left: "48px", right: "48px", bottom: `${HUD_SPACE}px` },
  maxZoom: 1,
} as const;

export function VectorWorkspace(props: WorkspaceModeProps) {
  return (
    <ReactFlowProvider>
      <Workspace {...props} />
    </ReactFlowProvider>
  );
}

const hostNodeId = (host: string) => `host:${host}`;
const sessionNodeId = (host: string, id: string) => `session:${host}:${id}`;

/** 正在敲字（输入框、可编辑区）时 Esc 归它们自己。 */
const editing = (t: EventTarget | null) =>
  t instanceof HTMLElement && (t.isContentEditable || t.closest("textarea, input, select, [contenteditable='true']") !== null);

function Workspace({ renderNewChat, renderSessionInput, renderSession, openClassic }: WorkspaceModeProps) {
  const hosts = useHosts();
  const fg = useGatewayId();
  const flow = useReactFlow<AnyNode>();
  const [layout, setLayout] = useState<Layout>(loadLayout);
  const [hidden, setHidden] = useState<Record<string, number>>(loadHidden);
  /** 选中的卡片（`cardKey`）。 */
  const [selected, setSelected] = useState<{ host: string; id: string } | null>(null);
  /** 原地放大的会话，和放大前卡片在容器里的位置（动画起点）。 */
  const [zoomed, setZoomed] = useState<{ host: string; id: string; from: DOMRect | null } | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  /** 放大着的会话的「缩回」（带动画）；Esc 用。 */
  const closeZoom = useRef<(() => void) | null>(null);
  const hudRef = useRef<HTMLDivElement>(null);

  // ---- 每台主机画哪些会话 ----
  const groups = useMemo(
    () =>
      hosts.map((h) => ({
        host: h,
        sessions: h.app ? visibleSessions(h.id, h.app, hidden) : [],
      })),
    [hosts, hidden],
  );
  const sessionOf = useCallback(
    (host: string, id: string): SessionSummary | null =>
      groups.find((g) => g.host.id === host)?.host.app?.sessions.find((s) => s.id === id) ?? null,
    [groups],
  );

  // 在跑 / 在等的会话盯着（订阅推送、拉一次历史）：卡片才看得到这一轮在干嘛、能直接批准。
  const watchKey = groups
    .flatMap((g) =>
      g.host.app ? g.sessions.filter((s) => g.host.app!.running.has(s.id) || g.host.app!.waiting.has(s.id)).map((s) => `${g.host.id}/${s.id}`) : [],
    )
    .join(",");
  useEffect(() => {
    for (const item of watchKey ? watchKey.split(",") : []) {
      const [host, id] = item.split("/");
      gatewayStore(host)?.watch(id);
    }
  }, [watchKey]);

  // 选中的卡片没了（移出、会话关了、主机断了）：取消选中；放大着的也收起。
  useEffect(() => {
    if (selected && !groups.some((g) => g.host.id === selected.host && g.sessions.some((s) => s.id === selected.id))) setSelected(null);
  }, [groups, selected]);

  // ---- 节点 ----
  const agents = useAgents(groups);
  const desired = useMemo(() => buildNodes(groups, layout, selected, agents), [groups, layout, selected, agents]);
  const edges = useMemo(() => buildEdges(groups, agents), [groups, agents]);
  const [nodes, setNodes] = useState<AnyNode[]>(() => desired);
  useEffect(() => {
    // 换数据时保留 React Flow 量好的尺寸、拖动中的状态。
    setNodes((prev) => {
      const old = new Map(prev.map((n) => [n.id, n]));
      return desired.map((n) => {
        const was = old.get(n.id);
        if (!was) return n;
        return { ...was, ...n, measured: was.measured, dragging: was.dragging, position: was.dragging ? was.position : n.position } as AnyNode;
      });
    });
  }, [desired]);
  const onNodesChange = useCallback((changes: NodeChangeset<AnyNode>) => setNodes((ns) => changes.applyTo(ns)), []);

  const persist = useCallback((next: Layout) => {
    setLayout(next);
    saveLayout(next);
  }, []);

  const onNodeDragStop: OnNodeDrag<AnyNode> = useCallback(
    (_e, _node, dragged) => {
      const next: Layout = { hosts: { ...layout.hosts }, cards: { ...layout.cards } };
      for (const n of dragged) {
        if (n.type === "host") next.hosts[n.data.host] = { x: Math.round(n.position.x), y: Math.round(n.position.y) };
        else if (n.type === "session") next.cards[cardKey(n.data.host, n.data.sessionId)] = { x: Math.round(n.position.x), y: Math.round(n.position.y) };
      }
      persist(next);
    },
    [layout, persist],
  );

  // 全景：把全部放进视野，底部给输入框让出来。
  const fitAll = useCallback((duration = 280) => void flow.fitView({ ...FIT, duration }), [flow]);
  // 自己没动过视口之前，卡片数一变就重新铺全景：刚连上时会话列表还没到，画布上只有空主机框，
  // 只铺一次会对着那个空框。用户拖过 / 缩放过（带事件的 move）就不再替他挪。
  // React Flow 自带的 fitView 参数在卡片量出尺寸之前就跑了；视口没就绪（onInit 之前）调了也不生效。
  const initialized = useNodesInitialized();
  const [viewportReady, setViewportReady] = useState(false);
  const userMoved = useRef(false);
  const fittedCount = useRef(0);
  useEffect(() => {
    if (!viewportReady || !initialized || userMoved.current || nodes.length === fittedCount.current) return;
    // 真铺了才记下张数：新卡片一来 initialized 会先掉回 false，这个定时器会被清掉、等量完重排。
    const t = window.setTimeout(() => {
      const first = fittedCount.current === 0;
      fittedCount.current = nodes.length;
      fitAll(first ? 0 : 280);
    }, 50);
    return () => window.clearTimeout(t);
  }, [viewportReady, initialized, nodes.length, fitAll]);

  // ---- 动作 ----
  const select = useCallback((host: string, id: string) => {
    if (host !== foregroundId()) focusGateway(host);
    gatewayStore(host)?.select(id);
    setSelected({ host, id });
  }, []);

  const actions: WorkspaceActions = useMemo(
    () => ({
      select,
      zoom: (host, id) => {
        select(host, id);
        const el = containerRef.current?.querySelector<HTMLElement>(`.react-flow__node[data-id="${CSS.escape(sessionNodeId(host, id))}"]`);
        const box = containerRef.current?.getBoundingClientRect();
        const r = el?.getBoundingClientRect();
        setZoomed({ host, id, from: r && box ? new DOMRect(r.x - box.x, r.y - box.y, r.width, r.height) : null });
      },
      hide: (host, id, updatedAt) => {
        const next = { ...hidden, [cardKey(host, id)]: updatedAt };
        setHidden(next);
        localStorage.setItem(HIDDEN_KEY, JSON.stringify(next));
      },
      newChat: (host) => {
        setSelected(null);
        if (host !== foregroundId()) focusGateway(host);
        // 新对话输入框要等 Dock 开出会话才挂上（换主机还会整个重挂）：出现了再聚焦，最多等 2 秒。
        const until = Date.now() + 2000;
        const tryFocus = () => {
          const ta = hudRef.current?.querySelector<HTMLTextAreaElement>("textarea");
          if (ta && !ta.closest("[data-session-input]")) ta.focus();
          else if (Date.now() < until) window.setTimeout(tryFocus, 50);
        };
        window.setTimeout(tryFocus, 0);
      },
      connect: (host) => void openGateway(host).catch((e) => store.reportError(e)),
      // 子代理的对话和操作在经典界面的子代理面板里：切回去、打开那个会话，再把面板翻到它。
      openAgent: (host, id, agentId) => {
        if (host !== foregroundId()) focusGateway(host);
        gatewayStore(host)?.select(id);
        openClassic(id);
        window.setTimeout(() => gatewayStore(host)?.openSubagent(id, agentId), 0);
      },
    }),
    [select, hidden, openClassic],
  );

  const onNodeClick: NodeMouseHandler<AnyNode> = useCallback(
    (_e, node) => {
      if (node.type === "session") select(node.data.host, node.data.sessionId);
    },
    [select],
  );
  const onNodeDoubleClick: NodeMouseHandler<AnyNode> = useCallback(
    (_e, node) => {
      if (node.type === "session") actions.zoom(node.data.host, node.data.sessionId);
    },
    [actions],
  );

  // Esc：放大着就缩回（输入框里也算，除非它自己用掉了这个键，比如关斜杠菜单）；
  // 没放大时只在不打字时取消选中——底部输入框里按 Esc 不该把它换成新对话。
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (zoomed) closeZoom.current?.();
      else if (selected && !editing(e.target)) setSelected(null);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [zoomed, selected]);

  const tidy = () => {
    persist({ hosts: {}, cards: {} });
    window.setTimeout(() => fitAll(), 60);
  };

  // ---- 底部输入框 ----
  const selectedSession = selected ? sessionOf(selected.host, selected.id) : null;
  const selectedHost = selected ? hosts.find((h) => h.id === selected.host) : null;
  let hud: ReactNode;
  if (selected && selectedSession && selected.host === fg) {
    hud = (
      <>
        <HudChip
          label={`发给「${selectedSession.title || "新对话"}」`}
          where={selectedHost?.name ?? ""}
          color={statusColor(selectedHost?.app ? statusOf(selectedHost.app, selected.id) : "idle")}
          onZoom={() => actions.zoom(selected.host, selected.id)}
          onClear={() => setSelected(null)}
        />
        <div data-session-input className="flex min-h-0 flex-col">
          {renderSessionInput(selectedSession)}
        </div>
      </>
    );
  } else {
    hud = renderNewChat((id) => select(fg, id));
  }

  const zoomedSession = zoomed && zoomed.host === fg ? sessionOf(zoomed.host, zoomed.id) : null;
  // 放大着的会话自己带输入框：底部那份先卸掉，同一个会话不挂两个输入框（草稿会互相盖）。
  if (zoomedSession) hud = null;
  const counts = groups.reduce((n, g) => n + g.sessions.length, 0);

  return (
    <ActionsContext.Provider value={actions}>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        {/* 全屏：左上角是系统红绿灯（中心 y=22），头栏高 44 让它居中，左边留出它的位置。 */}
        <header className="flex h-11 shrink-0 items-center gap-3 border-b border-line-soft pl-5 pr-3" data-tauri-drag-region>
          <TrafficLights />
          <span className="text-sm font-semibold text-ink" data-tauri-drag-region>
            矢量工作台
          </span>
          <span className="text-[12px] text-ink-4" data-tauri-drag-region>
            {hosts.filter((h) => h.connected).length} 台在线 · {counts} 个会话
          </span>
          <div className="flex-1" data-tauri-drag-region />
          <ModeSwitch onClassic={() => openClassic(null)} />
          <ZoomControls onFit={() => fitAll()} onTidy={tidy} />
        </header>
        <div ref={containerRef} className="vw-flow relative min-h-0 flex-1">
          <ReactFlow<AnyNode>
            nodes={nodes}
            edges={edges}
            nodeTypes={NODE_TYPES}
            onNodesChange={onNodesChange}
            onInit={() => setViewportReady(true)}
            onMoveStart={(e) => {
              if (e) userMoved.current = true;
            }}
            onNodeDragStop={onNodeDragStop}
            onNodeClick={onNodeClick}
            onNodeDoubleClick={onNodeDoubleClick}
            onPaneClick={() => setSelected(null)}
            elementsSelectable={false}
            nodesConnectable={false}
            zoomOnDoubleClick={false}
            minZoom={0.2}
            maxZoom={1.6}
            noDragClassName="nodrag"
            noPanClassName="nopan"
            proOptions={{ hideAttribution: true }}
          >
            <Background variant={BackgroundVariant.Dots} gap={22} size={1.4} color="#d4d4da" />
            <MiniMap
              position="top-right"
              pannable
              zoomable
              nodeColor={(n) =>
                n.type === "session"
                  ? statusColor((n as SessionNode).data.status)
                  : n.type === "agent"
                    ? agentColor((n as AgentNode).data.status)
                    : "rgba(173,181,189,0.25)"
              }
              nodeStrokeWidth={0}
              maskColor="rgba(245,245,247,0.7)"
              style={{ width: 168, height: 108 }}
            />
          </ReactFlow>

          {/* 底部固定的输入框：画布怎么缩放都 1:1 待在这。 */}
          <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex justify-center px-6 pb-1">
            <div ref={hudRef} className="vw-hud pointer-events-auto flex max-h-[70%] w-full max-w-[760px] flex-col">
              {hud}
            </div>
          </div>

          {zoomed && zoomedSession && (
            <ZoomedSession key={`${zoomed.host}/${zoomed.id}`} from={zoomed.from} onClose={() => setZoomed(null)} closeRef={closeZoom}>
              {(close) => renderSession(zoomedSession, close)}
            </ZoomedSession>
          )}
        </div>
      </div>
    </ActionsContext.Provider>
  );
}

/** 选卡片时要和「当前前台」比，但回调里不想因为前台变了就重建：直接读一次。 */
function foregroundId(): string {
  return store.client.gatewayId ?? "local";
}

function buildNodes(
  groups: { host: Host; sessions: SessionSummary[] }[],
  layout: Layout,
  selected: { host: string; id: string } | null,
  agents: Map<string, AgentChip[]>,
): AnyNode[] {
  const cards = new Map<string, ReturnType<typeof placeCards>>();
  const sizes = groups.map((g) => {
    const at = placeCards(
      g.host.id,
      g.sessions.map((s) => s.id),
      layout,
    );
    cards.set(g.host.id, at);
    return { id: g.host.id, ...frameSize(at.values()) };
  });
  const hostAt = placeHosts(sizes, layout);
  const out: AnyNode[] = [];
  groups.forEach((g, i) => {
    const { width, height } = sizes[i];
    const app = g.host.app;
    out.push({
      id: hostNodeId(g.host.id),
      type: "host",
      position: hostAt.get(g.host.id)!,
      dragHandle: ".vw-host-drag",
      width,
      height,
      zIndex: 0,
      data: {
        host: g.host.id,
        name: g.host.name,
        where: g.host.where,
        connected: g.host.connected,
        count: g.sessions.length,
        running: app ? g.sessions.filter((s) => app.running.has(s.id)).length : 0,
        waiting: app ? g.sessions.filter((s) => app.waiting.has(s.id)).length : 0,
        width,
        height,
      },
    });
    const at = cards.get(g.host.id)!;
    for (const s of g.sessions) {
      out.push({
        id: sessionNodeId(g.host.id, s.id),
        type: "session",
        parentId: hostNodeId(g.host.id),
        extent: "parent",
        // 拖到框边上框跟着长（松手后按卡片位置重算框的大小）。
        expandParent: true,
        position: at.get(s.id)!,
        zIndex: 1,
        data: {
          host: g.host.id,
          sessionId: s.id,
          status: app ? statusOf(app, s.id) : "idle",
          title: s.title,
          preset: s.preset,
          presetId: s.presetId,
          home: s.chat ? "" : s.home,
          origin: originOf(s, g.sessions),
          subagents: s.subagentsRunning,
          updatedAt: s.updatedAt,
          selected: !!selected && selected.host === g.host.id && selected.id === s.id,
        },
      });
      out.push(...agentNodes(g.host.id, s.id, agents.get(cardKey(g.host.id, s.id)) ?? []));
    }
  });
  return out;
}

// ---- 头栏零件 ----

function ModeSwitch({ onClassic }: { onClassic: () => void }) {
  return (
    <div className="flex h-7 items-center rounded-full bg-fill p-0.5 text-[12px] font-medium">
      <button type="button" onClick={onClassic} className="motion-colors h-6 rounded-full px-3 text-ink-3 hover:text-ink">
        经典
      </button>
      <span className="flex h-6 items-center rounded-full bg-white px-3 text-ink shadow-sm">矢量</span>
    </div>
  );
}

function ZoomControls({ onFit, onTidy }: { onFit: () => void; onTidy: () => void }) {
  const flow = useReactFlow();
  const zoom = useViewportStore((s) => Math.round(s.transform[2] * 100));
  const btn = "motion-colors flex size-7 items-center justify-center rounded-md text-ink-3 hover:bg-hover hover:text-ink";
  return (
    <div className="flex items-center gap-0.5">
      <button type="button" title="缩小" onClick={() => void flow.zoomOut({ duration: 160 })} className={btn}>
        <Minus size={14} />
      </button>
      <span className="w-11 text-center text-[12px] tabular-nums text-ink-3">{zoom}%</span>
      <button type="button" title="放大" onClick={() => void flow.zoomIn({ duration: 160 })} className={btn}>
        <Plus size={14} />
      </button>
      <button type="button" title="全景：全部放进视野" onClick={onFit} className={btn}>
        <Scan size={14} />
      </button>
      <button type="button" title="整理：按网格重新排开（清掉手动摆的位置）" onClick={onTidy} className={btn}>
        <LayoutGrid size={14} />
      </button>
    </div>
  );
}

function HudChip({ label, where, color, onZoom, onClear }: { label: string; where: string; color: string; onZoom: () => void; onClear: () => void }) {
  return (
    <div className="enter-fade mx-7 -mb-1 flex items-center gap-2 self-start rounded-t-[14px] bg-[#f5f5f7] px-3 pb-2 pt-1.5 text-[12px]">
      <span className="size-2 rounded-full" style={{ background: color }} />
      <span className="max-w-[360px] truncate font-medium text-ink-2">{label}</span>
      <span className="text-ink-4">@ {where}</span>
      <button type="button" onClick={onZoom} className="motion-colors rounded px-1.5 text-accent hover:bg-[#0a84ff14]">
        展开
      </button>
      <button type="button" title="取消选中（Esc）" onClick={onClear} className="motion-colors flex size-5 items-center justify-center rounded text-ink-4 hover:bg-hover hover:text-ink">
        <X size={12} />
      </button>
    </div>
  );
}

// ---- 原地放大 ----

/** 从卡片的位置放大成占满画布的会话区；收起时反着缩回去。 */
function ZoomedSession({
  from,
  onClose,
  closeRef,
  children,
}: {
  from: DOMRect | null;
  onClose: () => void;
  closeRef: { current: (() => void) | null };
  children: (close: () => void) => ReactNode;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const closing = useRef(false);
  const flip = useCallback(
    (reverse: boolean) => {
      const el = ref.current;
      if (!el) return null;
      const to = el.getBoundingClientRect();
      const box = el.offsetParent?.getBoundingClientRect();
      if (!from || !box || to.width === 0) {
        return el.animate([{ opacity: reverse ? 1 : 0 }, { opacity: reverse ? 0 : 1 }], { duration: 180, easing: "ease-out" });
      }
      const dx = from.x - (to.x - box.x);
      const dy = from.y - (to.y - box.y);
      const sx = from.width / to.width;
      const sy = from.height / to.height;
      const small = { transform: `translate(${dx}px, ${dy}px) scale(${sx}, ${sy})`, opacity: 0.4 };
      const full = { transform: "none", opacity: 1 };
      return el.animate(reverse ? [full, small] : [small, full], { duration: 280, easing: "cubic-bezier(0.2, 0, 0, 1)" });
    },
    [from],
  );
  useEffect(() => {
    flip(false);
  }, [flip]);
  const close = useCallback(() => {
    if (closing.current) return;
    closing.current = true;
    const a = flip(true);
    if (a) a.onfinish = onClose;
    else onClose();
  }, [flip, onClose]);
  useEffect(() => {
    closeRef.current = close;
    return () => {
      if (closeRef.current === close) closeRef.current = null;
    };
  }, [close, closeRef]);
  return (
    <div
      ref={ref}
      className="absolute inset-3 z-20 flex min-h-0 origin-top-left flex-col overflow-hidden rounded-2xl border border-line-strong bg-pane shadow-[0_18px_48px_rgba(0,0,0,0.18)]"
    >
      {children(close)}
    </div>
  );
}

/** 会话卡下面那一排子代理：在跑的在前，放不下就留最后一格写「+N」（点开看全部）。 */
function agentNodes(host: string, sessionId: string, chips: AgentChip[]): AgentNode[] {
  if (chips.length === 0) return [];
  const shown = chips.length > AGENT_MAX ? chips.slice(0, AGENT_MAX - 1) : chips;
  const more = chips.length - shown.length;
  const step = AGENT_W + (CARD_W - AGENT_MAX * AGENT_W) / (AGENT_MAX - 1);
  const parentId = sessionNodeId(host, sessionId);
  const node = (i: number, data: AgentNode["data"]): AgentNode => ({
    id: `agent:${host}:${sessionId}:${data.agentId ?? "more"}`,
    type: "agent",
    parentId,
    position: { x: i * step, y: CARD_H + AGENT_GAP },
    draggable: false,
    zIndex: 1,
    data,
  });
  const out = shown.map((c, i) =>
    node(i, { host, sessionId, agentId: c.agentId, role: c.role, description: c.description, status: c.status, doing: c.doing, more: 0 }),
  );
  if (more > 0) {
    out.push(node(shown.length, { host, sessionId, agentId: null, role: "", description: "", status: "idle", doing: null, more }));
  }
  return out;
}

/** 子卡片上写的来源：谁分出来的、带没带上下文、第几轮。 */
export function lineageLabel(l: Lineage): string {
  // `from`（升格）是较新的 Dock 才有的字段：老的没有就当不是升格来的。
  const who = (l as Lineage & { from?: string | null }).from
    ? "升格"
    : ({ model: "模型分出", user: "分出", workflow: "工作流", plugin: "插件起的" } as Record<string, string>)[l.by] ?? "分出";
  const how = l.context === "fork" ? "带上下文" : "空白";
  const turn = l.at.turn !== null ? ` · 第 ${l.at.turn + 1} 轮` : "";
  return `${who} · ${how}${turn}`;
}

/**
 * 两种线：会话 → 它下面的子代理（实线，子代理的状态色）；父会话 → 从它分出来的会话（虚线，写着怎么分的）。
 * 来源线只连同一台主机上、两头都在画布上的。
 */
function buildEdges(groups: { host: Host; sessions: SessionSummary[] }[], agents: Map<string, AgentChip[]>): Edge[] {
  const out: Edge[] = [];
  for (const g of groups) {
    const here = new Set(g.sessions.map((s) => s.id));
    for (const s of g.sessions) {
      const chips = agents.get(cardKey(g.host.id, s.id)) ?? [];
      for (const n of agentNodes(g.host.id, s.id, chips)) {
        out.push({
          id: `e:${n.id}`,
          source: sessionNodeId(g.host.id, s.id),
          sourceHandle: "agents",
          target: n.id,
          targetHandle: "in",
          type: "straight",
          selectable: false,
          style: { stroke: n.data.agentId ? agentColor(n.data.status) : "#ced4da", strokeWidth: 1.2 },
        });
      }
      const l = s.lineage;
      if (l && here.has(l.parent)) {
        out.push({
          id: `lineage:${g.host.id}:${s.id}`,
          source: sessionNodeId(g.host.id, l.parent),
          sourceHandle: "out",
          target: sessionNodeId(g.host.id, s.id),
          targetHandle: "in",
          selectable: false,
          // 怎么分出来的写在子卡片上（两张卡挨着时线太短，字放不下）。
          style: { stroke: "#868e96", strokeWidth: 1.4, strokeDasharray: "6 5" },
        });
      }
    }
  }
  return out;
}

/** 卡片上那一行来源：「分自〈父会话标题〉· 怎么分的」。父会话不在这台的列表里就只写怎么分的。 */
function originOf(s: SessionSummary, siblings: SessionSummary[]): string | null {
  if (!s.lineage) return null;
  const parent = siblings.find((p) => p.id === s.lineage!.parent);
  return parent ? `分自「${parent.title || "新对话"}」· ${lineageLabel(s.lineage)}` : lineageLabel(s.lineage);
}
