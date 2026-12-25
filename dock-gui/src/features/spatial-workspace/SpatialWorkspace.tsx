// Spatial Workspace：把整个窗口换成一张 Excalidraw 风格的无限画布。会话是画布上的手绘小人（不套卡片），
// 不按主机圈框——卡片自己标 `@本机:s1` / `@vps:s2`。画布上放哪些会话由空间自己记（和经典界面
// 开着哪些页无关）；在跑 / 等你的自动上来。
//
// 分层：2D 是卡片（Thinking / Tools Call），调工具时右边自动展开详情（TODO + 工具 / 应用）；
// 点卡片进 1D 聊天视图（浮在画布上的完整会话），Esc 退回 2D。子代理也在这里打开，不跳经典界面。
// 底部固定一个输入框：有目标（⇧点卡片）就是那个会话的输入区，没有就是新对话。输入框里 `@本机:s1`
// 这样的提及发送时直接发给那个会话（哪台主机都行，不用先切过去）。
//
// 数据全来自 GUI 现有的 gateways.ts（每台一份 DockStore），不改 dock.1、不改网关。
// 别的主机上的会话（输入区、1D、浏览器 / MCP App 面板）包在 `GatewayScope` 里画：里面的组件
// 直接连那台，不切前台网关。

import "@xyflow/react/dist/base.css";
import "./spatial.css";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode, type RefObject } from "react";
import {
  Background,
  BackgroundVariant,
  MiniMap,
  PanOnScrollMode,
  ReactFlow,
  ReactFlowProvider,
  useNodesInitialized,
  useReactFlow,
  useViewportStore,
  type NodeChangeset,
  type NodeMouseHandler,
  type OnNodeDrag,
} from "@xyflow/react";
import { ArrowLeft, Clapperboard, Columns2, MessageSquare, PanelRight, X } from "lucide-react";
import type { SessionSummary } from "../../model";
import type { TodoStatus } from "../../components/tools/specs";
import { focusGateway, GatewayScope, gatewayStore, openGateway, store, useGatewayId } from "../../dock/store";
import { usePrefs } from "../../dock/prefs";
import { IconButton } from "../../components/chrome";
import { focusPanelWindow } from "../../components/PanelChrome";
import { finishedLabel } from "../../dock/todos";
import { SidePanels } from "../../components/SidePanels";
import { SplitDivider } from "../../components/SplitDivider";
import { CANVAS_PANEL, type SidePanel } from "../../components/ToolPanel";
import { SubagentPage } from "../../components/SubagentPage";
import { chromeFit, closeSide, hideSide, openSide, sideWidth, type Side } from "./side";
import {
  ComposerMentionsContext,
  FeatureHostContext,
  setWorkspaceOpener,
  toolPanelFor,
  useFeatureHost,
  useToolPanelVersion,
  type ComposerMentions,
  type FeatureHost,
  type MentionItem,
  type WorkspaceModeProps,
  type WorkspaceOpen,
} from "../registry";
import { AGENT_RANK, statusOf, useAgents, useHosts, visibleSessions, type AgentChip, type CardStatus, type Host } from "./hosts";
import {
  AGENT_GAP,
  AGENT_MAX,
  AGENT_W,
  CARD_H,
  CARD_W,
  cardKey,
  cardNeed,
  cardSize,
  dropForks,
  fillLayout,
  GAP_X,
  LABEL_H,
  needOf,
  reseat,
  reservedRects,
  resizeTo,
  settle,
  spotFor,
  takenRects,
  tidyAll,
  TODO_GAP,
  AGENT_H,
  APP_GAP,
  APP_H,
  APP_MAX,
  APP_W,
  BROWSER_H,
  BROWSER_W,
  BOARD_H,
  BOARD_W,
  EMBED_H,
  EMBED_W,
  FOLD_H,
  FOLD_W,
  branchKey,
  CUA_H,
  LANE_GAP,
  loadBranches,
  loadHudCollapsed,
  loadMinimap,
  loadNotes,
  loadOpened,
  loadSideRatio,
  loadView,
  loadZones,
  saveBranches,
  saveHudCollapsed,
  saveMinimap,
  saveNotes,
  saveOpened,
  saveSideRatio,
  saveView,
  saveZones,
  TODO_W,
  ZOOM_MAX,
  ZOOM_MIN,
  ZONE_DEFAULT_H,
  ZONE_DEFAULT_W,
  ZONE_MIN_H,
  ZONE_MIN_W,
  NOTE_DEFAULT_H,
  NOTE_DEFAULT_W,
  NOTE_MIN_H,
  NOTE_MIN_W,
  insideZone,
  tidySelection,
  type Block,
  type Branches as BranchState,
  type NoteItem,
  type ZoneItem,
  TODO_H,
  TODO_MAX,
  LANE_X_GAP,
  handleOf,
  hostLabel,
  loadHidden,
  loadLayout,
  loadMembers,
  mention,
  saveHidden,
  saveLayout,
  saveMembers,
  type Footprint,
  type Hidden,
  type Layout,
  type Members,
  type Rect,
  type SettleCard,
  type XY,
} from "./layout";
import {
  ActionsContext,
  AgentCard,
  agentColor,
  TodoCard,
  AppCard,
  appColor,
  type AppNode,
  type AppSharer,
  type AppUse,
  FAR_ZOOM,
  hostColor,
  latestReplyOf,
  liveOf,
  SessionCard,
  StatusPill,
  statusColor,
  todoColor,
  TONES,
  type AgentNode,
  type TodoNode,
  type SessionNode,
  type WorkspaceActions,
} from "./nodes";
import { OneDStage, type Showing } from "./one-d/stage";
import { RoughEdge, type RoughEdgeType } from "./edges";
import { roughLine, seedOf } from "./rough";
import { NoteCard, ZoneCard, type NoteNode, type ZoneNode } from "./annotations";
import { ex } from "./theme";
import { withAlpha } from "../../dock/colors";
import { ComposerFrames } from "./frames";
import { lineageLabel, originOf } from "./origin";
import type { Doing } from "../../dock/activity";
import { personOf, type Person } from "./figure";
import { Actor } from "./folk/Actor";
import { PenLayer } from "./pen";
import { ModeSwitch } from "../../components/ModeSwitch";
import {
  HelpButton,
  HistoryIsland,
  MentionBar,
  OffscreenWaitingBar,
  SelectionBar,
  SessionPicker,
  SpaceSearch,
  TitleBlock,
  Toolbar,
  TopLeft,
  WireMenu,
  ZoomIsland,
  type Filter,
  type MentionTarget,
  type OffscreenWaiting,
  type SpaceSearchEntry,
  type Tool,
  type WireTransfer,
} from "./chrome";

const NODE_TYPES = { session: SessionCard, todo: TodoCard, app: AppCard, agent: AgentCard, zone: ZoneCard, note: NoteCard };
const EDGE_TYPES = { rough: RoughEdge };
type AnyNode = SessionNode | TodoNode | AppNode | AgentNode | ZoneNode | NoteNode;

/** 底部输入框占掉的高度：全景时让开。 */
const HUD_SPACE = 250;
const FIT = {
  padding: { top: "96px", left: "64px", right: "64px", bottom: `${HUD_SPACE}px` },
  maxZoom: 1,
} as const;

export function SpatialWorkspace(props: WorkspaceModeProps) {
  return (
    <ReactFlowProvider>
      <Workspace {...props} />
    </ReactFlowProvider>
  );
}

const sessionNodeId = (host: string, id: string) => `session:${host}:${id}`;

/** 点在这些东西上是在用它们自己，不是在点会话。 */
const CONTROLS = "button, a, input, textarea, select, [role='button']";

/** 正在敲字（输入框、可编辑区）时快捷键归它们自己。 */
const editing = (t: EventTarget | null) =>
  t instanceof HTMLElement && (t.isContentEditable || t.closest("textarea, input, select, [contenteditable='true']") !== null);

/**
 * `#root` 挂着 CSS zoom（设置 › 字号）：`getBoundingClientRect` 与 `clientX` 是缩放后的像素，
 * 写进画布里元素的 left / top 要除回去，不然预览框、拉线跟手偏一截。没缩放时是 1。
 */
const cssScale = (el: HTMLElement, rect: DOMRect) => (el.offsetWidth ? rect.width / el.offsetWidth : 1) || 1;

/** 撤销 / 重做的一格：摆放、成员、移出、分叉、分区与便签一起记（全部可 ⌘Z 撤销）。 */
interface Snapshot {
  layout: Layout;
  members: Members;
  hidden: Hidden;
  /** 分叉出去的卡片：拖过的位置、关掉的。 */
  branches: BranchState;
  zones: ZoneItem[];
  notes: NoteItem[];
}

type Group = { host: Host; sessions: SessionSummary[] };

function Workspace({ renderNewChat, renderSessionInput, renderSession, openClassic }: WorkspaceModeProps) {
  const hosts = useHosts();
  const fg = useGatewayId();
  const flow = useReactFlow<AnyNode>();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [flowEl, setFlowEl] = useState<HTMLDivElement | null>(null);
  const hudRef = useRef<HTMLDivElement>(null);

  // ---- 本地状态：摆放 / 成员 / 移出 / 分区 / 便签，带撤销 ----
  const [snap, setSnap] = useState<Snapshot>(() => ({
    layout: loadLayout(),
    members: loadMembers() ?? {},
    hidden: loadHidden(),
    branches: loadBranches(),
    zones: loadZones(),
    notes: loadNotes(),
  }));
  const [past, setPast] = useState<Snapshot[]>([]);
  const [future, setFuture] = useState<Snapshot[]>([]);
  const snapRef = useRef(snap);
  /** 换成另一份：只存变了的那几样。 */
  const put = useCallback((n: Snapshot) => {
    const cur = snapRef.current;
    if (n === cur) return;
    snapRef.current = n;
    if (n.layout !== cur.layout) saveLayout(n.layout);
    if (n.members !== cur.members) saveMembers(n.members);
    if (n.hidden !== cur.hidden) saveHidden(n.hidden);
    if (n.branches !== cur.branches) saveBranches(n.branches);
    if (n.zones !== cur.zones) saveZones(n.zones);
    if (n.notes !== cur.notes) saveNotes(n.notes);
    setSnap(n);
  }, []);
  /**
   * 改摆放。`undoable = false` 是画布自己做的（给新卡定位置、放进新会话）：不占撤销的一格，
   * 但撤销栈里的每一格也照样补上——不然一撤销，刚放好的卡就没了位置、甚至不见了。
   */
  const commit = useCallback(
    (next: (s: Snapshot) => Snapshot, undoable = true) => {
      const cur = snapRef.current;
      const n = next(cur);
      if (undoable) {
        if (n === cur) return;
        setPast((p) => [...p.slice(-49), cur]);
        setFuture([]);
      } else {
        const carry = (list: Snapshot[]) => {
          const out = list.map(next);
          return out.every((x, i) => x === list[i]) ? list : out;
        };
        setPast(carry);
        setFuture(carry);
      }
      put(n);
    },
    [put],
  );
  const undo = useCallback(() => {
    if (!past.length) return;
    const cur = snapRef.current;
    setFuture((f) => [cur, ...f]);
    setPast((p) => p.slice(0, -1));
    put(past[past.length - 1]);
  }, [past, put]);
  const redo = useCallback(() => {
    if (!future.length) return;
    const cur = snapRef.current;
    setPast((p) => [...p, cur]);
    setFuture((f) => f.slice(1));
    put(future[0]);
  }, [future, put]);

  // 第一次进空间（没存过成员）：拿各台当时开着的会话垫一次底，之后就各管各的。
  const seeded = useRef(loadMembers() !== null);
  useEffect(() => {
    if (seeded.current) return;
    const ready = hosts.filter((h) => h.connected && h.app && h.app.sessions.length > 0);
    if (!ready.length) return;
    seeded.current = true;
    const members: Members = {};
    // 还没落盘的页（新对话输入框预开的空会话，updatedAt 是占位的最大值）不算。
    const now = Date.now();
    for (const h of ready) for (const s of h.app!.sessions) if (s.open && s.updatedAt <= now) members[cardKey(h.id, s.id)] = now;
    commit((cur) => ({ ...cur, members }), false);
  }, [hosts, commit]);

  // ---- 画哪些会话 ----
  const groups: Group[] = useMemo(
    () => hosts.filter((h) => h.app).map((h) => ({ host: h, sessions: visibleSessions(h.id, h.app!, snap.members, snap.hidden) })),
    [hosts, snap.members, snap.hidden],
  );
  const sessionOf = useCallback(
    (host: string, id: string): SessionSummary | null => hosts.find((h) => h.id === host)?.app?.sessions.find((s) => s.id === id) ?? null,
    [hosts],
  );
  const statusAt = useCallback(
    (host: string, id: string): CardStatus => {
      const app = hosts.find((h) => h.id === host)?.app;
      return app ? statusOf(app, id) : "idle";
    },
    [hosts],
  );

  // 画布上的会话都盯着（订阅推送、拉一次历史）：卡片才看得到这一轮在干嘛、能直接批准。
  const watchKey = groups.flatMap((g) => g.sessions.filter((s) => s.open).map((s) => `${g.host.id}/${s.id}`)).join(",");
  useEffect(() => {
    for (const item of watchKey ? watchKey.split(",") : []) {
      const [host, id] = item.split("/");
      gatewayStore(host)?.watch(id);
    }
  }, [watchKey]);

  // ---- 交互状态 ----
  /** 底部输入框的目标（发给这个会话）。 */
  const [target, setTarget] = useState<{ host: string; id: string } | null>(null);
  /** 1D 视图：哪个会话（和子代理）、从卡片哪个位置放大出来。 */
  const [zoomed, setZoomed] = useState<{ host: string; id: string; agentId: string | null; from: DOMRect | null } | null>(null);
  const closeZoom = useRef<(() => void) | null>(null);
  /** 在画布上「打开」过的 App 界面（会话 → 面板 kind）：持久记在 localStorage。 */
  const [opened, setOpened] = useState<Record<string, string[]>>(() => loadOpened());
  useEffect(() => saveOpened(opened), [opened]);
  /** 1D 正在收回：卡片先淡回来，和收回动画同时进行。 */
  const [leavingZoom, setLeavingZoom] = useState(false);
  /** 1D 伴随分栏模式（不挡住右边画布上的浏览器/白板卡）。 */
  const [splitOneD, setSplitOneD] = useState(false);
  /** 右侧面板那一栏（side.ts）：文件、子代理、审查、浏览器……在 Spatial 里点开的都在这，不丢给底下的经典界面。 */
  const [side, setSide] = useState<Side | null>(null);
  const sideRef = useRef<HTMLDivElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const [rootWidth, setRootWidth] = useState(0);
  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setRootWidth(el.clientWidth));
    ro.observe(el);
    setRootWidth(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  const [sideRatio, setSideRatio] = useState(() => loadSideRatio());
  /** 界面刚开到画布上：等那张卡出来，飞过去给人看（1D 并排画布时）。 */
  const [toShow, setToShow] = useState<{ host: string; kind: string } | null>(null);
  const [tool, setTool] = useState<Tool>("select");
  const [spaceHeld, setSpaceHeld] = useState(false);
  const [filter, setFilter] = useState<Filter>("all");
  const [minimap, setMinimap] = useState(() => loadMinimap());
  useEffect(() => saveMinimap(minimap), [minimap]);
  const [hudCollapsed, setHudCollapsed] = useState(() => loadHudCollapsed());
  useEffect(() => saveHudCollapsed(hudCollapsed), [hudCollapsed]);
  const [help, setHelp] = useState(false);
  const [picker, setPicker] = useState(false);
  const [searchOpen, setSearchOpen] = useState(false);
  const [expandedForks, setExpandedForks] = useState<{ todos: Set<string>; agents: Set<string>; apps: Set<string> }>(() => ({
    todos: new Set(),
    agents: new Set(),
    apps: new Set(),
  }));
  const [returningKeys, setReturningKeys] = useState<Set<string>>(() => new Set());
  const panning = tool === "hand" || spaceHeld;

  // 目标没了（移出、会话没了、主机断了）：取消。
  useEffect(() => {
    if (target && !groups.some((g) => g.host.id === target.host && g.sessions.some((s) => s.id === target.id))) setTarget(null);
  }, [groups, target]);

  // ---- 节点 / 连线 ----
  const agents = useAgents(groups);
  const forks = useForks(groups);
  const panelVersion = useToolPanelVersion();
  const [autoEditZone, setAutoEditZone] = useState<string | null>(null);
  const [autoEditNote, setAutoEditNote] = useState<string | null>(null);
  // 缩远了卡片只剩字：TODO 和子代理两个分叉先收起来，画面只留会话和来源箭头（位置照样按有它们算）。
  const far = useViewportStore((v) => v.transform[2] < FAR_ZOOM);
  const plans = useMemo(
    () => planCards(groups, snap.layout, agents, forks, filter, snap.branches, opened, expandedForks, snap.members),
    // panelVersion：MCP App 的工具表到了 / 变了，哪些调用有界面跟着变。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [groups, snap.layout, agents, forks, filter, snap.branches, opened, panelVersion, expandedForks, snap.members],
  );

  // ---- 视口：自己动过没有、正在看哪 ----
  // 没动过 = 一直看全景：卡片数一变就重新铺全景。动过（拖、缩放、跳到某张卡）就不再替他挪，
  // 看到哪、放多大记下来，下次打开还在那；按「全景」回到没动过。
  const [savedView] = useState(() => loadView());
  const userMoved = useRef(savedView !== null);
  const [viewportReady, setViewportReady] = useState(false);
  const moved = useCallback(() => {
    userMoved.current = true;
  }, []);
  /** 工具栏是不是在标题下面那一行（画布窄，side.ts 的 `chromeFit`）：上面要多让一行。 */
  const lowRef = useRef(false);
  /** 没被顶栏和输入框挡住的那块（容器里的像素）。 */
  const clearArea = useCallback(() => {
    const el = containerRef.current;
    const hud = hudRef.current?.offsetHeight ?? 0;
    return { left: 24, top: lowRef.current ? 132 : 64, right: (el?.clientWidth || 1200) - 24, bottom: (el?.clientHeight || 800) - (hud ? hud + 16 : 72) };
  }, []);

  // ---- 定位：每张会话、每块分叉第一次出现时定一个位置并存下来，之后只有拖动 / 拉大小 / 整理会动 ----
  /** 上一次画布上有哪些（按主机；会话列表还没到的主机不算）：用来认「又回来」的会话。 */
  const shown = useRef<Map<string, Set<string>>>(new Map());
  const settled = useMemo(() => {
    const back = plans.filter((p) => shown.current.get(p.host.id)?.has(p.key) === false).map((p) => p.key);
    const base = back.length
      ? reseat(plans, snap.layout, back, extraRects(plans.filter((p) => !back.includes(p.key)), snap.layout, snap.notes))
      : snap.layout;
    // 正在看某处时来的新会话放在那附近；一下来一批（刚连上一台主机）还是按行排。
    const fresh = plans.filter((p) => base[p.key]?.x === undefined);
    let prefer: XY | null = null;
    if (userMoved.current && fresh.length > 0 && fresh.length <= 2) {
      const { x, y, zoom } = viewportReady ? flow.getViewport() : (savedView ?? { x: 0, y: 0, zoom: 1 });
      const a = clearArea();
      prefer = {
        x: Math.round(((a.left + a.right) / 2 - x) / zoom - CARD_W / 2),
        y: Math.round(((a.top + a.bottom) / 2 - y) / zoom - CARD_H / 2),
      };
    }
    return settle(plans, base, extraRects(plans, base, snap.notes), prefer);
  }, [plans, snap.layout, snap.notes, flow, clearArea, viewportReady, savedView]);
  useEffect(() => {
    shown.current = new Map(
      groups.filter((g) => g.host.app!.sessions.length > 0).map((g) => [g.host.id, new Set(g.sessions.map((s) => cardKey(g.host.id, s.id)))]),
    );
    if (settled === snap.layout) return;
    commit((cur) => {
      const layout = cur.layout === snap.layout ? settled : fillLayout(cur.layout, settled);
      return layout === cur.layout ? cur : { ...cur, layout };
    }, false);
  }, [groups, settled, snap.layout, commit]);

  const desired = useMemo(
    () => buildNodes(plans, settled, target, far, snap.branches, snap.zones, snap.notes, autoEditZone, autoEditNote, returningKeys),
    [plans, settled, target, far, snap.branches, snap.zones, snap.notes, autoEditZone, autoEditNote, returningKeys],
  );
  // 动作里读最新的一份，不用因为流式更新频繁换引用、让子节点跟着重渲染。
  const plansRef = useRef(plans);
  plansRef.current = plans;
  const settledRef = useRef(settled);
  settledRef.current = settled;
  const edges = useMemo(() => buildEdges(desired), [desired]);
  const [nodes, setNodes] = useState<AnyNode[]>(() => desired);
  // ---- Zone 拖动协同：拖动分区框时连带框内的会话与便签一起走 ----
  const zoneDragRef = useRef<{ zoneId: string; startX: number; startY: number; followers: { id: string; type: "session" | "note"; x: number; y: number }[] } | null>(null);
  useEffect(() => {
    // 换数据时保留 React Flow 量好的尺寸、选中状态与拖动中的状态。
    // 拖分区框时框里跟着走的卡不是 React Flow 在拖（没有 dragging），也要用手上的位置，
    // 不然拖的途中会话一刷新就弹回原位、下一帧再跳过来。
    const following = new Set(zoneDragRef.current?.followers.map((f) => f.id) ?? []);
    setNodes((prev) => {
      const old = new Map(prev.map((n) => [n.id, n]));
      return desired.map((n) => {
        const was = old.get(n.id);
        if (!was) return n;
        // 正在拖 / 正在拉大小的：位置、大小用它手上的，别被数据刷新弹回去。
        if (was.resizing)
          return { ...was, ...n, selected: was.selected, measured: was.measured, resizing: true, position: was.position, width: was.width, height: was.height } as AnyNode;
        const keep = was.dragging || following.has(n.id);
        return { ...was, ...n, selected: was.selected, measured: was.measured, dragging: was.dragging, position: keep ? was.position : n.position } as AnyNode;
      });
    });
  }, [desired]);
  const onNodesChange = useCallback((changes: NodeChangeset<AnyNode>) => setNodes((ns) => changes.applyTo(ns)), []);

  const onNodeDragStart: OnNodeDrag<AnyNode> = useCallback(
    (_e, node) => {
      if (node.type !== "zone") {
        zoneDragRef.current = null;
        return;
      }
      const z = node.data.zone;
      const zw = node.width ?? z.w;
      const zh = node.height ?? z.h;
      const box = { x: node.position.x, y: node.position.y, w: zw, h: zh };
      const followers: { id: string; type: "session" | "note"; x: number; y: number }[] = [];
      for (const n of nodes) {
        if (n.type === "session") {
          const nw = n.width ?? CARD_W;
          const nh = n.height ?? CARD_H;
          if (insideZone(box, { x: n.position.x, y: n.position.y, w: nw, h: nh })) followers.push({ id: n.id, type: "session", x: n.position.x, y: n.position.y });
        } else if (n.type === "note") {
          const nw = n.width ?? n.data.note.w;
          const nh = n.height ?? n.data.note.h;
          if (insideZone(box, { x: n.position.x, y: n.position.y, w: nw, h: nh })) followers.push({ id: n.id, type: "note", x: n.position.x, y: n.position.y });
        }
      }
      zoneDragRef.current = { zoneId: node.id, startX: node.position.x, startY: node.position.y, followers };
    },
    [nodes],
  );
  const onNodeDrag: OnNodeDrag<AnyNode> = useCallback((_e, node) => {
    const drag = zoneDragRef.current;
    if (!drag || drag.zoneId !== node.id || drag.followers.length === 0) return;
    const dx = node.position.x - drag.startX;
    const dy = node.position.y - drag.startY;
    const fMap = new Map(drag.followers.map((f) => [f.id, f]));
    setNodes((prev) =>
      prev.map((n) => {
        const f = fMap.get(n.id);
        return f ? ({ ...n, position: { x: f.x + dx, y: f.y + dy } } as AnyNode) : n;
      }),
    );
  }, []);

  const onNodeDragStop: OnNodeDrag<AnyNode> = useCallback(
    (_e, node, dragged) => {
      const drag = zoneDragRef.current;
      zoneDragRef.current = null;
      const moved = dragged.filter((n): n is SessionNode => n.type === "session");
      const forked = dragged.filter((n): n is TodoNode | AppNode | AgentNode => n.type === "todo" || n.type === "app" || n.type === "agent");
      const movedZones = dragged.filter((n): n is ZoneNode => n.type === "zone");
      const movedNotes = dragged.filter((n): n is NoteNode => n.type === "note");
      const followers = drag && drag.zoneId === node.id ? drag.followers : [];
      const dx = drag ? Math.round(node.position.x - drag.startX) : 0;
      const dy = drag ? Math.round(node.position.y - drag.startY) : 0;
      if (!moved.length && !forked.length && !movedZones.length && !movedNotes.length && !followers.length) return;
      commit((cur) => {
        let layout = cur.layout;
        if (moved.length || followers.some((f) => f.type === "session")) {
          layout = { ...layout };
          for (const n of moved) {
            const k = cardKey(n.data.host, n.data.sessionId);
            // 分叉跟到新地方重新找位置：原来被邻居挤开的，挪到空处就回到会话身边。
            layout[k] = { ...dropForks(layout, k)[k], x: Math.round(n.position.x), y: Math.round(n.position.y) };
          }
          for (const f of followers) {
            if (f.type !== "session") continue;
            const sn = nodes.find((x): x is SessionNode => x.id === f.id);
            if (!sn) continue;
            const k = cardKey(sn.data.host, sn.data.sessionId);
            layout[k] = { ...layout[k], x: Math.round(f.x + dx), y: Math.round(f.y + dy) };
          }
        }
        let branches = cur.branches;
        if (forked.length) {
          branches = { ...branches };
          for (const n of forked) {
            const k = branchKey(cardKey(n.data.host, n.data.sessionId), n.data.branch);
            branches[k] = { ...branches[k], x: Math.round(n.position.x), y: Math.round(n.position.y) };
          }
        }
        let zones = cur.zones;
        if (movedZones.length) {
          const zMap = new Map(movedZones.map((z) => [z.data.zone.id, z]));
          zones = zones.map((z) => {
            const mn = zMap.get(z.id);
            return mn ? { ...z, x: Math.round(mn.position.x), y: Math.round(mn.position.y) } : z;
          });
        }
        let notes = cur.notes;
        if (movedNotes.length || followers.some((f) => f.type === "note")) {
          const nMap = new Map(movedNotes.map((nt) => [nt.data.note.id, nt]));
          const fnMap = new Map(followers.filter((f) => f.type === "note").map((f) => [f.id, f]));
          notes = notes.map((nt) => {
            const mn = nMap.get(nt.id);
            if (mn) return { ...nt, x: Math.round(mn.position.x), y: Math.round(mn.position.y) };
            const f = fnMap.get(`note:${nt.id}`);
            return f ? { ...nt, x: Math.round(f.x + dx), y: Math.round(f.y + dy) } : nt;
          });
        }
        return { ...cur, layout, branches, zones, notes };
      });
    },
    [commit, nodes],
  );

  // 全景：把全部放进视野，上下给标题和输入框让出来。
  const fitAll = useCallback(
    (duration = 280) => void flow.fitView({ ...FIT, padding: { ...FIT.padding, top: lowRef.current ? "152px" : FIT.padding.top }, duration }),
    [flow],
  );
  // 自己没动过视口之前，卡片数一变就重新铺全景（刚连上时会话列表还没到）。视口没就绪（onInit 之前）调了也不生效。
  const initialized = useNodesInitialized();
  const fittedCount = useRef(-1);
  const cardCount = plans.length;
  useEffect(() => {
    if (!viewportReady || !initialized || userMoved.current || cardCount === fittedCount.current) return;
    const t = window.setTimeout(() => {
      const first = fittedCount.current === -1;
      fittedCount.current = cardCount;
      fitAll(first ? 0 : 280);
    }, 50);
    return () => window.clearTimeout(t);
  }, [viewportReady, initialized, cardCount, fitAll]);
  const viewChecked = useRef(savedView === null);
  /** 「全景」：之后来新会话也自动放进视野，直到自己再动。 */
  const showAll = useCallback(() => {
    viewChecked.current = true;
    userMoved.current = false;
    fittedCount.current = plansRef.current.length;
    saveView(null);
    fitAll();
  }, [fitAll]);
  // 回到上次看的地方，结果一张卡都看不见（会话都移走了、远程没连上）：铺全景，别对着空白发呆。
  useEffect(() => {
    if (viewChecked.current || !viewportReady || !initialized || cardCount === 0) return;
    const t = window.setTimeout(() => {
      viewChecked.current = true;
      const el = containerRef.current;
      if (!el) return;
      const { x, y, zoom } = flow.getViewport();
      const inView = plansRef.current.some((p) => {
        const at = settledRef.current[p.key];
        if (at?.x === undefined || at.y === undefined) return false;
        const [l, t0] = [at.x * zoom + x, at.y * zoom + y];
        return l < el.clientWidth && l + p.size.w * zoom > 0 && t0 < el.clientHeight && t0 + p.size.h * zoom > 0;
      });
      if (inView) return;
      userMoved.current = false;
      fittedCount.current = cardCount;
      fitAll();
    }, 1200);
    return () => window.clearTimeout(t);
  }, [viewportReady, initialized, cardCount, flow, fitAll]);
  /** 看不见才平移，挪到刚好露出来，不改缩放。 */
  const revealRect = useCallback(
    (at: Rect) => {
      const { x, y, zoom } = flow.getViewport();
      const a = clearArea();
      const shift = (lo: number, hi: number, min: number, max: number) => (lo < min || hi - lo > max - min ? min - lo : hi > max ? max - hi : 0);
      const dx = shift(at.x * zoom + x, (at.x + at.w) * zoom + x, a.left, a.right);
      const dy = shift(at.y * zoom + y, (at.y + at.h) * zoom + y, a.top, a.bottom);
      if (dx || dy) void flow.setViewport({ x: x + dx, y: y + dy, zoom }, { duration: 280 });
    },
    [flow, clearArea],
  );
  const reveal = useCallback(
    (key: string) => {
      const at = settledRef.current[key];
      if (at?.x === undefined || at.y === undefined) return;
      const size = cardSize(settledRef.current, key);
      revealRect({ x: at.x, y: at.y - LABEL_H, w: size.w, h: size.h + LABEL_H });
    },
    [revealRect],
  );
  /** 展开的应用卡：等它定好位、量出大小，再保证看得见（就是要去操作它）。 */
  const revealBranch = useCallback(
    (host: string, id: string, branch: string) =>
      window.setTimeout(() => {
        const n = flow.getInternalNode(`app:${host}:${id}:${branch}`);
        if (n) revealRect({ ...n.internals.positionAbsolute, w: n.measured.width ?? n.width ?? 0, h: n.measured.height ?? n.height ?? 0 });
      }, 160),
    [flow, revealRect],
  );
  /** 刚放上来的那张：定好位置后保证看得见（没动过视口时本来就会铺全景）。 */
  const [toReveal, setToReveal] = useState<string | null>(null);
  useEffect(() => {
    if (!toReveal || settled[toReveal]?.x === undefined) return;
    setToReveal(null);
    if (userMoved.current) reveal(toReveal);
  }, [toReveal, settled, reveal]);

  // ---- 动作 ----
  const focusHost = (host: string) => {
    if (host !== foregroundId()) focusGateway(host);
  };
  const addMember = useCallback(
    (host: string, id: string, undoable = true) =>
      commit((cur) => {
        const key = cardKey(host, id);
        if (key in cur.members && !(key in cur.hidden)) return cur;
        const hidden = { ...cur.hidden };
        delete hidden[key];
        return { ...cur, members: { ...cur.members, [key]: Date.now() }, hidden };
      }, undoable),
    [commit],
  );
  // 选目标 / 打开 1D 不切前台网关：那台的组件包在 `GatewayScope` 里，直接连它。
  const doTarget = useCallback((host: string, id: string) => {
    gatewayStore(host)?.select(id);
    setTarget({ host, id });
  }, []);
  /**
   * 把光标放进输入框。输入框常常晚一步才挂上（换目标、开关着的会话、换主机都会重挂）：出现了再聚焦，
   * 2 秒内被重挂冲掉就补一次；其间在别处点了一下、按了 Esc 就算了。
   */
  const focusRun = useRef(0);
  const focusInput = useCallback((find: () => HTMLTextAreaElement | null | undefined) => {
    const run = ++focusRun.current;
    const until = Date.now() + 2000;
    let got = false;
    const tick = () => {
      if (run !== focusRun.current || Date.now() > until) return;
      const ta = find();
      const on = document.activeElement;
      const nowhere = !on || on === document.body;
      if (got && !nowhere && on !== ta) return;
      if (ta && on !== ta) ta.focus({ preventScroll: true });
      got ||= !!ta;
      window.setTimeout(tick, 50);
    };
    window.setTimeout(tick, 0);
  }, []);
  /** 光标进底部输入框（目标是这个会话）。等你处理的不抢：那里要按的是批准 / 选项。 */
  const focusTarget = useCallback(
    (host: string, id: string) => {
      if (gatewayStore(host)?.getApp().waiting.has(id)) return;
      focusInput(() => hudRef.current?.querySelector<HTMLTextAreaElement>(`[data-session-input="${CSS.escape(cardKey(host, id))}"] [data-composer] textarea`));
    },
    [focusInput],
  );
  const doOpen = useCallback((host: string, id: string, agentId: string | null = null) => {
    gatewayStore(host)?.select(id);
    setTarget({ host, id });
    if (!agentId && !gatewayStore(host)?.getApp().waiting.has(id))
      focusInput(() => containerRef.current?.querySelector<HTMLTextAreaElement>(".sw-1d [data-composer] textarea"));
    const el = containerRef.current?.querySelector<HTMLElement>(`.react-flow__node[data-id="${CSS.escape(sessionNodeId(host, id))}"]`);
    const box = containerRef.current?.getBoundingClientRect();
    const r = el?.getBoundingClientRect();
    setZoomed({ host, id, agentId, from: r && box ? new DOMRect(r.x - box.x, r.y - box.y, r.width, r.height) : null });
  }, [focusInput]);
  const focusNewChat = useCallback((host: string) => {
    setTarget(null);
    setHudCollapsed(false);
    focusHost(host);
    focusInput(() => hudRef.current?.querySelector<HTMLTextAreaElement>("textarea:not([data-session-input] textarea)"));
  }, [focusInput]);

  // ---- 「打开…」：面板、文件、子代理、别的会话，全开在 Spatial 里 ----
  /** 正在看的会话：1D 里的，没进 1D 就是输入框的目标。 */
  const focusRef = useRef<{ host: string; id: string } | null>(null);
  focusRef.current = zoomed ? { host: zoomed.host, id: zoomed.id } : target;

  // 离开 Spatial（切回经典）：经典界面只认前台网关，先把它切到
  // 正在看的那个会话（1D 里的 / 输入框目标）所在的主机，再让经典界面打开那个会话。
  const mode = usePrefs().workspaceMode;
  useEffect(() => {
    if (mode) return;
    const at = focusRef.current;
    if (!at) return;
    openClassic(at.id, at.host);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [mode]);
  const sessionForServer = useRef<(server: string) => { host: string; id: string } | null>(() => null);
  sessionForServer.current = (server) => {
    for (const [key, uses] of forks.apps) if (uses.some((u) => u.kind === "mcp" && u.server === server)) {
      const [host, id] = key.split("\n");
      return { host, id };
    }
    const latest = groups.flatMap((g) => g.sessions.map((s) => ({ host: g.host.id, s }))).sort((a, b) => b.s.updatedAt - a.s.updatedAt)[0];
    return latest ? { host: latest.host, id: latest.s.id } : null;
  };
  const commitRef = useRef(commit);
  commitRef.current = commit;
  const groupsRef = useRef(groups);
  groupsRef.current = groups;
  /**
   * MCP App 的界面开在画布上（同一扇窗里只能挂一份，不能右侧再挂一份）：挂在 `at` 那个会话下面；
   * 没给就找画布上用过这个服务的会话，再没有就最近有动静的那个。
   */
  const openApp = useCallback((kind: string, from: { host: string; id: string } | null): { host: string; id: string } | null => {
    const server0 = decodeURIComponent(kind.split(":")[1] ?? "");
    const at = from ?? sessionForServer.current(server0);
    if (!at) return null;
    const key = cardKey(at.host, at.id);
    setOpened((o) => (o[key]?.includes(kind) ? o : { ...o, [key]: [...(o[key] ?? []), kind] }));
    // 关掉过就重新放出来。界面按项目共用一张卡、挂在同项目的某个会话下面（shareAppEntries）：
    // 同项目每个会话上记的「关掉」都清掉。
    const server = decodeURIComponent(kind.split(":")[1] ?? "");
    const cwd = groupsRef.current.find((g) => g.host.id === at.host)?.sessions.find((s) => s.id === at.id)?.cwd;
    const keys = groupsRef.current
      .filter((g) => g.host.id === at.host)
      .flatMap((g) => g.sessions.filter((s) => s.id === at.id || (cwd !== undefined && s.cwd === cwd)).map((s) => cardKey(at.host, s.id)));
    commitRef.current((cur) => {
      let branches = cur.branches;
      for (const card of keys.length ? keys : [key]) {
        const k = branchKey(card, `app:mcp:${server}`);
        if (!branches[k]?.closed) continue;
        const { closed: _closed, ...rest } = branches[k];
        branches = { ...branches, [k]: rest };
      }
      return branches === cur.branches ? cur : { ...cur, branches };
    }, false);
    return at;
  }, []);
  const appHost = useFeatureHost();
  /** 每次渲染换成最新的一份：外面登记的回调、快捷键都从这里进。 */
  const openRef = useRef<(what: WorkspaceOpen) => void>(() => {});
  openRef.current = (what) => {
    if (what.open === "session") {
      if (!what.threadId) return;
      addMember(what.host, what.threadId, false);
      doOpen(what.host, what.threadId);
      return;
    }
    const focus = focusRef.current;
    const at = what.threadId ? { host: what.host, id: what.threadId } : focus;
    if (what.open === "panel" && what.kind.startsWith("mcp-app:")) {
      const on = openApp(what.kind, at);
      if (!on) appHost.toast("先点一个会话，再打开它");
      // 正在 1D 里看这个会话：画布在后面，并排摆出来、飞到那张卡，不然等于没打开。
      else if (zoomed && zoomed.host === on.host && zoomed.id === on.id) {
        setSide(hideSide);
        setSplitOneD(true);
        setToShow({ host: on.host, kind: what.kind });
      }
      return;
    }
    // 盖在底下的经典界面替它那个会话要开面板（没人点）：在看别的会话就不打扰。
    if (what.open === "panel" && what.threadId && focus && (focus.id !== what.threadId || focus.host !== what.host)) return;
    if (!at) return appHost.toast("先点一个会话，再打开它的面板");
    // 面板调的是前台那台 Dock：别的主机上的会话先把前台切过去（画布、1D 不受影响）。
    if (at.host !== foregroundId()) focusGateway(at.host === "local" ? null : at.host);
    const put = () => setSide((cur) => openSide(cur, at, what));
    // 已经拖成独立窗的：提到前面，不再开一份。
    if (what.open === "panel") void focusPanelWindow(what.kind).then((focused) => focused || put());
    else put();
  };
  useEffect(() => setWorkspaceOpener((what) => openRef.current(what)), []);
  /** 画在 Spatial 里的功能（卡片、面板、输入框）用的宿主：面板开在这边的栏里。 */
  const sideHost = useMemo<FeatureHost>(
    () => ({
      openPanel: (kind) => openRef.current({ host: focusRef.current?.host ?? "local", threadId: null, open: "panel", kind }),
      closePanel: (kind) => setSide((cur) => closeSide(cur, kind as SidePanel)),
      toast: appHost.toast,
    }),
    [appHost],
  );
  // 栏只跟一个会话：离开它（回 2D、换会话、换前台主机）就收起来；面板还挂着，没保存的修改不丢。
  const zoomKey = zoomed ? cardKey(zoomed.host, zoomed.id) : null;
  const targetKey = target ? cardKey(target.host, target.id) : null;
  useEffect(() => {
    setSide((cur) => (cur && zoomKey !== cardKey(cur.host, cur.id) ? hideSide(cur) : cur));
  }, [zoomKey, targetKey]);
  useEffect(() => {
    setSide((cur) => (cur && fg !== cur.host ? hideSide(cur) : cur));
  }, [fg]);
  const sideSession = side && fg === side.host ? sessionOf(side.host, side.id) : null;
  const sideShown = !!side?.shown && !!sideSession;
  const sideW = sideWidth(rootWidth, sideRatio);
  /** 画布上的岛按画布自己的宽度摆（开着右侧栏时窄一截）。 */
  const fit = chromeFit((rootWidth || window.innerWidth) - (sideShown ? sideW : 0));
  lowRef.current = fit.low;
  // 2D 里开出右侧栏：画布从右边窄了一截，正看着的那张卡被挤出去就挪回来。
  useEffect(() => {
    if (sideShown && !zoomed && side) reveal(cardKey(side.host, side.id));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sideShown]);
  // Agent 请你接手浏览器：1D 里看不到画布上的浏览器卡，把它在右边打开（同经典界面）。关掉后不再弹。
  const zoomStore = zoomed ? gatewayStore(zoomed.host) : null;
  const handoff = useSyncExternalStore(
    useCallback((fn: () => void) => zoomStore?.subscribe(fn) ?? (() => {}), [zoomStore]),
    () => (zoomed ? (zoomStore?.pendingHandoff(zoomed.id) ?? false) : false),
  );
  useEffect(() => {
    if (handoff && zoomed && !splitOneD) openRef.current({ host: zoomed.host, threadId: zoomed.id, open: "panel", kind: "browser" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [handoff, zoomKey]);

  // 快捷提及条点了会话：往正挂着的输入框里插一个提及（提前声明供 Zone / 批量选择使用）。
  const inserters = useRef(new Set<(key: string) => void>());
  // 输入框收起时没人订阅：先排着、把输入框展开，挂上后一次补进去（@全部、分区 @ 不能白点）。
  const pendingMentions = useRef<string[]>([]);
  const insertMention = useCallback((host: string, id: string) => {
    const key = `${host}\n${id}`;
    if (inserters.current.size === 0) {
      if (!pendingMentions.current.includes(key)) pendingMentions.current.push(key);
      setHudCollapsed(false);
      return;
    }
    for (const fn of inserters.current) fn(key);
  }, []);

  const nodesRef = useRef(nodes);
  nodesRef.current = nodes;
  const flowWidth = useViewportStore((v) => v.width);
  useEffect(() => {
    if (!toShow) return;
    const node = nodes.find((n) => n.type === "app" && n.data.panel === toShow.kind && n.data.host === toShow.host);
    // 右侧栏刚收起：等画布量到新宽度再算，不然按窄的那份缩放，卡片只剩一小块。
    if (!node || Math.abs(flowWidth - (containerRef.current?.clientWidth ?? flowWidth)) > 1) return;
    setToShow(null);
    moved();
    // 左半边是对话：留出来，卡片摆进右半边。
    const left = Math.min(640, Math.max(420, (containerRef.current?.clientWidth ?? 1200) / 2));
    void flow.fitView({ nodes: [{ id: node.id }], padding: { top: "72px", left: `${left + 24}px`, right: "24px", bottom: "24px" }, maxZoom: 1, duration: 320 });
  }, [toShow, nodes, flow, flowWidth, moved]);

  // ---- 视图居中 & 「等你处理」跳转 ----
  const focusSession = useCallback(
    (host: string, id: string) => {
      doTarget(host, id);
      moved();
      void flow.fitView({ nodes: [{ id: sessionNodeId(host, id) }], padding: 0.45, maxZoom: 1, duration: 320 });
    },
    [doTarget, flow, moved],
  );
  const waitingCursor = useRef(0);
  const focusNextWaiting = useCallback(() => {
    const waiting = nodesRef.current.filter((n): n is SessionNode => n.type === "session" && n.data.status === "waiting");
    if (waiting.length === 0) return;
    const idx = waitingCursor.current % waiting.length;
    waitingCursor.current = (idx + 1) % waiting.length;
    const pick = waiting[idx];
    focusSession(pick.data.host, pick.data.sessionId);
  }, [focusSession]);

  // ---- Fork 后自动将新会话放进空间并靠在父会话旁边 ----
  const pendingFork = useRef<{ host: string; parentId: string; known: Set<string>; at: number } | null>(null);
  useEffect(() => {
    const pf = pendingFork.current;
    if (!pf) return;
    if (Date.now() - pf.at > 15000) {
      pendingFork.current = null;
      return;
    }
    const hostObj = hosts.find((h) => h.id === pf.host);
    const list = hostObj?.app?.sessions ?? [];
    const created = list.find((s) => !pf.known.has(s.id) && s.lineage?.parent === pf.parentId);
    if (!created) return;
    pendingFork.current = null;
    const parentKey = cardKey(pf.host, pf.parentId);
    const newKey = cardKey(pf.host, created.id);
    commit((cur) => {
      const parent = cur.layout[parentKey];
      const hidden = { ...cur.hidden };
      delete hidden[newKey];
      let layout = cur.layout;
      if (parent?.x !== undefined && parent.y !== undefined) {
        const plans = plansRef.current;
        const right = parent.x + cardNeed(cardSize(layout, parentKey)).w + GAP_X;
        const at = spotFor({ x: right, y: parent.y }, { w: CARD_W, h: CARD_H }, reservedRects(plans, layout, extraRects(plans, layout, cur.notes)));
        layout = { ...layout, [newKey]: at };
      }
      return { ...cur, members: { ...cur.members, [newKey]: Date.now() }, hidden, layout };
    });
    doTarget(pf.host, created.id);
    focusTarget(pf.host, created.id);
    setToReveal(newKey);
  }, [hosts, commit, doTarget, focusTarget]);

  // ---- 回焦 / 群发闪烁波纹 ----
  const flashTimers = useRef<Map<string, number>>(new Map());
  const flashSession = useCallback((host: string, id: string) => {
    const k = cardKey(host, id);
    const old = flashTimers.current.get(k);
    if (old) window.clearTimeout(old);
    setReturningKeys((s) => {
      const n = new Set(s);
      n.add(k);
      return n;
    });
    const t = window.setTimeout(() => {
      flashTimers.current.delete(k);
      setReturningKeys((s) => {
        if (!s.has(k)) return s;
        const n = new Set(s);
        n.delete(k);
        return n;
      });
    }, 950);
    flashTimers.current.set(k, t);
  }, []);

  // ---- Zone / Note 创建（支持拖出任意宽高或单击默认居中放）与批量操作 ----
  const createZone = useCallback(
    (box: { x: number; y: number; w?: number; h?: number }) => {
      const id = `z_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
      const w = Math.max(ZONE_MIN_W, Math.round(box.w ?? ZONE_DEFAULT_W));
      const h = Math.max(ZONE_MIN_H, Math.round(box.h ?? ZONE_DEFAULT_H));
      const zone: ZoneItem = {
        id,
        title: "新分区",
        x: Math.round(box.x),
        y: Math.round(box.y),
        w,
        h,
        color: "violet",
        createdAt: Date.now(),
      };
      commit((cur) => ({ ...cur, zones: [...cur.zones, zone] }));
      setAutoEditZone(id);
      window.setTimeout(() => setAutoEditZone((v) => (v === id ? null : v)), 600);
    },
    [commit],
  );

  const createNote = useCallback(
    (box: { x: number; y: number; w?: number; h?: number }) => {
      const id = `n_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
      const w = Math.max(NOTE_MIN_W, Math.round(box.w ?? NOTE_DEFAULT_W));
      const h = Math.max(NOTE_MIN_H, Math.round(box.h ?? NOTE_DEFAULT_H));
      const note: NoteItem = {
        id,
        text: "",
        x: Math.round(box.x),
        y: Math.round(box.y),
        w,
        h,
        color: "yellow",
        createdAt: Date.now(),
      };
      commit((cur) => ({ ...cur, notes: [...cur.notes, note] }));
      setAutoEditNote(id);
      window.setTimeout(() => setAutoEditNote((v) => (v === id ? null : v)), 600);
    },
    [commit],
  );

  // ---- Excalidraw 式画框/便签工具预览状态 ----
  const [drawBox, setDrawBox] = useState<{ sx: number; sy: number; cx: number; cy: number } | null>(null);
  const drawBoxRef = useRef<{ sx: number; sy: number; cx: number; cy: number } | null>(null);
  drawBoxRef.current = drawBox;

  // ---- 拉线传话状态（按住右侧把手拖向目标会话） ----
  const [wiring, setWiring] = useState<{
    fromHost: string;
    fromId: string;
    sx: number;
    sy: number;
    cx: number;
    cy: number;
    hoverId: string | null;
  } | null>(null);
  const [wireMenu, setWireMenu] = useState<WireTransfer | null>(null);

  const hitSessionAt = useCallback(
    (clientX: number, clientY: number, excludeHost: string, excludeId: string): SessionNode | null => {
      const box = containerRef.current?.getBoundingClientRect();
      if (!box) return null;
      const fp = flow.screenToFlowPosition({ x: clientX, y: clientY });
      const pad = 18;
      for (const n of nodesRef.current) {
        if (n.type !== "session") continue;
        if (n.data.host === excludeHost && n.data.sessionId === excludeId) continue;
        const nw = n.width ?? CARD_W;
        const nh = n.height ?? CARD_H;
        if (fp.x >= n.position.x - pad && fp.x <= n.position.x + nw + pad && fp.y >= n.position.y - pad && fp.y <= n.position.y + nh + pad) {
          return n;
        }
      }
      return null;
    },
    [flow],
  );

  const startWire = useCallback(
    (fromHost: string, fromId: string, client: { x: number; y: number }) => {
      const el = containerRef.current;
      const rect = el?.getBoundingClientRect();
      if (!el || !rect) return;
      const s = cssScale(el, rect);
      const sx = (client.x - rect.left) / s;
      const sy = (client.y - rect.top) / s;
      setWiring({ fromHost, fromId, sx, sy, cx: sx, cy: sy, hoverId: null });

      const onMove = (ev: PointerEvent) => {
        const hit = hitSessionAt(ev.clientX, ev.clientY, fromHost, fromId);
        setWiring((cur) => (cur ? { ...cur, cx: (ev.clientX - rect.left) / s, cy: (ev.clientY - rect.top) / s, hoverId: hit?.id ?? null } : null));
      };
      const onUp = (ev: PointerEvent) => {
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onUp);
        setWiring(null);
        const hit = hitSessionAt(ev.clientX, ev.clientY, fromHost, fromId);
        if (!hit) return;
        const fromNode = nodesRef.current.find((n): n is SessionNode => n.type === "session" && n.data.host === fromHost && n.data.sessionId === fromId);
        const thread = gatewayStore(fromHost)?.getThread(fromId);
        const summary = thread ? latestReplyOf(thread) : null;
        setWireMenu({
          fromHost,
          fromId,
          fromMention: fromNode?.data.mention ?? `@${fromId}`,
          toHost: hit.data.host,
          toId: hit.data.sessionId,
          toMention: hit.data.mention,
          toTitle: hit.data.title || "新对话",
          x: Math.min(rect.width / s - 276, (ev.clientX - rect.left) / s + 8),
          y: Math.min(rect.height / s - 180, (ev.clientY - rect.top) / s + 8),
          summary,
        });
      };
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onUp);
    },
    [hitSessionAt],
  );

  const toggleExpandFork = useCallback((host: string, sessionId: string, kind: "todos" | "agents" | "apps") => {
    const key = cardKey(host, sessionId);
    setExpandedForks((cur) => {
      const nextSet = new Set(cur[kind]);
      if (nextSet.has(key)) nextSet.delete(key);
      else nextSet.add(key);
      return { ...cur, [kind]: nextSet };
    });
    // 展开多出来的那几行 TODO 每次重新找地方（条数会变）。
    if (kind === "todos")
      commit((cur) => {
        const { [TODOS_MORE]: was, ...forks } = cur.layout[key]?.forks ?? {};
        return was ? { ...cur, layout: { ...cur.layout, [key]: { ...cur.layout[key], forks } } } : cur;
      }, false);
  }, [commit]);

  const insertNoteText = useCallback((text: string) => {
    setHudCollapsed(false);
    window.setTimeout(() => {
      const ta = hudRef.current?.querySelector<HTMLTextAreaElement>("textarea");
      if (!ta) return;
      const prev = ta.value;
      const next = prev.trim() ? `${prev.replace(/\s+$/, "")}\n${text}` : text;
      const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
      if (setter) {
        setter.call(ta, next);
        ta.dispatchEvent(new Event("input", { bubbles: true }));
      }
      ta.focus();
    }, 20);
  }, []);

  const selectedSessions = useMemo(
    () => nodes.filter((n): n is SessionNode => n.type === "session" && !!n.selected),
    [nodes],
  );
  const clearSelection = useCallback(() => {
    setNodes((ns) => (ns.some((n) => n.selected) ? ns.map((n) => (n.selected ? { ...n, selected: false } : n)) : ns));
  }, []);

  const wrapSelectedInZone = useCallback(() => {
    if (selectedSessions.length < 1) return;
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const s of selectedSessions) {
      // 连它分叉出去的一起圈进来。
      for (const n of nodesRef.current) {
        const mine = n.id === s.id;
        if (!mine && n.parentId !== s.id) continue;
        const x = n.position.x + (mine ? 0 : s.position.x);
        const y = n.position.y + (mine ? 0 : s.position.y);
        minX = Math.min(minX, x);
        minY = Math.min(minY, y);
        maxX = Math.max(maxX, x + (n.width ?? CARD_W));
        maxY = Math.max(maxY, y + (n.height ?? CARD_H));
      }
    }
    if (!Number.isFinite(minX)) return;
    const pad = 44;
    const id = `z_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`;
    const zone: ZoneItem = {
      id,
      title: "任务分组",
      x: Math.round(minX - pad),
      y: Math.round(minY - pad),
      w: Math.round(maxX - minX + pad * 2),
      h: Math.round(maxY - minY + pad * 2),
      color: "violet",
      createdAt: Date.now(),
    };
    commit((cur) => ({ ...cur, zones: [...cur.zones, zone] }));
    clearSelection();
    setAutoEditZone(id);
    window.setTimeout(() => setAutoEditZone((v) => (v === id ? null : v)), 600);
  }, [selectedSessions, commit, clearSelection]);

  const mentionSelected = useCallback(() => {
    for (const s of selectedSessions) insertMention(s.data.host, s.data.sessionId);
  }, [selectedSessions, insertMention]);

  const hideSelected = useCallback(() => {
    if (!selectedSessions.length) return;
    commit((cur) => {
      const members = { ...cur.members };
      const hidden = { ...cur.hidden };
      for (const s of selectedSessions) {
        const key = cardKey(s.data.host, s.data.sessionId);
        delete members[key];
        hidden[key] = s.data.updatedAt;
      }
      return { ...cur, members, hidden };
    });
    clearSelection();
  }, [selectedSessions, commit, clearSelection]);

  const actions: WorkspaceActions = useMemo(
    () => ({
      target: doTarget,
      open: (host, id) => doOpen(host, id),
      hide: (host, id, updatedAt) =>
        commit((cur) => {
          const key = cardKey(host, id);
          const members = { ...cur.members };
          delete members[key];
          return { ...cur, members, hidden: { ...cur.hidden, [key]: updatedAt } };
        }),
      renameSession: (host, id, title) => void gatewayStore(host)?.rename(id, title),
      stopSession: (host, id) => void gatewayStore(host)?.cancel(id),
      forkSession: (host, id) => {
        const gs = gatewayStore(host);
        if (!gs) return;
        pendingFork.current = { host, parentId: id, known: new Set(gs.getApp().sessions.map((s) => s.id)), at: Date.now() };
        // 画布自己把新卡摆在父卡旁边：不切会话、不换前台主机（别的主机上的卡分叉也不把新对话的主机换掉）。
        void gs.fork(id, undefined, { open: false }).then((err) => {
          if (err) {
            pendingFork.current = null;
            store.reportError(new Error(err));
          }
        });
      },
      resetBranches: (host, id) => {
        const prefix = `${cardKey(host, id)}\n`;
        commit((cur) => {
          let changed = false;
          const branches: BranchState = {};
          for (const [k, v] of Object.entries(cur.branches)) {
            if (!k.startsWith(prefix)) {
              branches[k] = v;
              continue;
            }
            changed = true;
            // 保留折叠态和拉过的尺寸，清掉手动位置偏移和关闭签名，让分叉整齐回归。
            if (v.folded !== undefined || v.w !== undefined || v.h !== undefined) {
              branches[k] = { ...(v.folded !== undefined ? { folded: v.folded } : {}), ...(v.w !== undefined ? { w: v.w } : {}), ...(v.h !== undefined ? { h: v.h } : {}) };
            }
          }
          return changed ? { ...cur, branches, layout: dropForks(cur.layout, cardKey(host, id)) } : cur;
        });
      },
      focusSession,
      openAgent: (host, id, agentId) => doOpen(host, id, agentId),
      resizeCard: (host, id, box) =>
        commit((cur) => {
          const plans = plansRef.current;
          const to = { x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
          return { ...cur, layout: resizeTo(plans, cur.layout, cardKey(host, id), to, extraRects(plans, cur.layout, cur.notes)) };
        }),
      resizeBranch: (host, id, branch, box) =>
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          const next = { ...cur.branches[k], x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
          return { ...cur, branches: { ...cur.branches, [k]: next } };
        }),
      foldBranch: (host, id, branch, fold) => {
        if (!fold) revealBranch(host, id, branch);
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          const { folded: _was, ...rest } = cur.branches[k] ?? {};
          return { ...cur, branches: { ...cur.branches, [k]: { ...rest, folded: fold } } };
        });
      },
      closeBranch: (host, id, branch, sig, alsoKeys = []) => {
        if (branch.startsWith("app:mcp:")) {
          const server = branch.slice("app:mcp:".length);
          setOpened((o) => {
            let next = o;
            for (const key of [cardKey(host, id), ...alsoKeys]) {
              if (!next[key]) continue;
              next = { ...next, [key]: next[key].filter((k) => decodeURIComponent(k.split(":")[1] ?? "") !== server) };
            }
            return next;
          });
        }
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          return { ...cur, branches: { ...cur.branches, [k]: { ...cur.branches[k], closed: sig } } };
        });
      },
      updateZone: (id, patch) =>
        commit((cur) => ({
          ...cur,
          zones: cur.zones.map((z) => (z.id === id ? { ...z, ...patch } : z)),
        })),
      deleteZone: (id) =>
        commit((cur) => ({
          ...cur,
          zones: cur.zones.filter((z) => z.id !== id),
        })),
      tidyZone: (id) =>
        commit((cur) => {
          const z = cur.zones.find((x) => x.id === id);
          if (!z) return cur;
          const insideKeys = nodesRef.current
            .filter((n): n is SessionNode => n.type === "session" && insideZone(z, { x: n.position.x, y: n.position.y, w: n.width ?? CARD_W, h: n.height ?? CARD_H }))
            .map((n) => cardKey(n.data.host, n.data.sessionId));
          if (insideKeys.length < 1) return cur;
          const nextLayout = tidyKeys(insideKeys, plansRef.current, cur);
          // 同时顺便把框扩到刚好包住整理后的会话。
          let minX = z.x;
          let minY = z.y;
          let maxX = z.x + z.w;
          let maxY = z.y + z.h;
          for (const k of insideKeys) {
            const p = nextLayout[k];
            const fp = needIn(plansRef.current)(k);
            if (!p || p.x === undefined || p.y === undefined) continue;
            minX = Math.min(minX, p.x - 36);
            minY = Math.min(minY, p.y - 36);
            maxX = Math.max(maxX, p.x + fp.w + 36);
            maxY = Math.max(maxY, p.y + fp.h + 36);
          }
          const zones = cur.zones.map((x) => (x.id === id ? { ...x, x: Math.round(minX), y: Math.round(minY), w: Math.round(maxX - minX), h: Math.round(maxY - minY) } : x));
          return { ...cur, layout: nextLayout, zones };
        }),
      mentionZone: (id) => {
        const z = snap.zones.find((x) => x.id === id);
        if (!z) return;
        for (const n of nodesRef.current) {
          if (n.type !== "session") continue;
          if (insideZone(z, { x: n.position.x, y: n.position.y, w: n.width ?? CARD_W, h: n.height ?? CARD_H })) {
            insertMention(n.data.host, n.data.sessionId);
          }
        }
      },
      updateNote: (id, patch) =>
        commit((cur) => ({
          ...cur,
          notes: cur.notes.map((nt) => (nt.id === id ? { ...nt, ...patch } : nt)),
        })),
      deleteNote: (id) =>
        commit((cur) => ({
          ...cur,
          notes: cur.notes.filter((nt) => nt.id !== id),
        })),
      insertNoteText,
      toggleExpandFork,
      startWire,
    }),
    [doTarget, doOpen, commit, focusSession, revealBranch, snap.zones, insertMention, insertNoteText, toggleExpandFork, startWire],
  );

  // 点击层级：单击设输入目标、光标进输入框（接着打字就是发给它），双击打开 1D；⇧+点击交给 React Flow 多选。
  const onNodeClick: NodeMouseHandler<AnyNode> = useCallback(
    (e, node) => {
      if (panning || node.type !== "session") return;
      if (e.shiftKey) return;
      doTarget(node.data.host, node.data.sessionId);
      if (hudCollapsed || (e.target instanceof Element && e.target.closest(CONTROLS))) return;
      focusTarget(node.data.host, node.data.sessionId);
    },
    [panning, doTarget, focusTarget, hudCollapsed],
  );
  const onNodeDoubleClick: NodeMouseHandler<AnyNode> = useCallback(
    (e, node) => {
      if (panning || node.type !== "session") return;
      // 连点卡片上的按钮（停止、分叉、展开…）是在点按钮，不是要进 1D。
      if (e.target instanceof Element && e.target.closest(CONTROLS)) return;
      doOpen(node.data.host, node.data.sessionId);
    },
    [panning, doOpen],
  );

  const tidy = useCallback(() => {
    const selKeys = selectedSessions.map((n) => cardKey(n.data.host, n.data.sessionId));
    if (selKeys.length >= 2) {
      const selPrefixes = selKeys.map((k) => `${k}\n`);
      commit((cur) => {
        const nextLayout = tidyKeys(selKeys, plansRef.current, cur);
        const branches: BranchState = {};
        for (const [k, v] of Object.entries(cur.branches)) {
          if (selPrefixes.some((p) => k.startsWith(p))) {
            const { x: _x, y: _y, ...rest } = v;
            if (Object.keys(rest).length) branches[k] = rest;
          } else branches[k] = v;
        }
        return { ...cur, layout: nextLayout, branches };
      });
      return;
    }
    // 全图整理：保留会话与分叉拉过的大小/折叠态，清掉位置和手动拖歪的分叉偏移。
    commit((cur) => {
      const branches: BranchState = {};
      for (const [k, v] of Object.entries(cur.branches)) {
        const { x: _x, y: _y, ...rest } = v;
        if (Object.keys(rest).length) branches[k] = rest;
      }
      return {
        ...cur,
        layout: tidyAll(
          plansRef.current.map((p) => p.key),
          cur.layout,
          needIn(plansRef.current),
          cur.notes,
        ),
        branches,
      };
    });
    window.setTimeout(showAll, 60);
  }, [selectedSessions, commit, showAll]);

  // ---- 快捷键（Excalidraw 那一套） ----
  /** 从空着的输入框里按住空格拖画布：松开后光标还给它。 */
  const panFrom = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      // 菜单、设置页这些浮在上面的先用掉 Esc（components/escape.ts），剩下的才轮到这里一层层退。
      if (e.defaultPrevented) return;
      // 设置页盖在上面：按键是给它的，别在底下动画布。
      if (rootRef.current?.closest(".settings-open")) return;
      // 输入法组字时的按键（Esc 收起候选、空格选词）归输入法。
      if (e.isComposing || e.keyCode === 229) return;
      const typing = editing(e.target);
      const hudInput = e.target instanceof HTMLTextAreaElement && hudRef.current?.contains(e.target) ? e.target : null;
      if (e.key === "Escape") {
        focusRun.current++;
        if (searchOpen || help || picker || wireMenu) {
          setSearchOpen(false);
          setHelp(false);
          setPicker(false);
          setWireMenu(null);
        } else if (tool === "zone" || tool === "note") {
          setTool("select");
          setDrawBox(null);
        }
        // 一层一层退：在面板里打字先离开输入框，再收起面板，再回 2D。
        else if (sideShown && typing && sideRef.current?.contains(e.target as Node)) (e.target as HTMLElement).blur();
        else if (sideShown) setSide(hideSide);
        else if (zoomed) closeZoom.current?.();
        // 在输入框里先离开输入框（草稿、目标都留着），再按一次才取消目标。
        else if (hudInput) hudInput.blur();
        else if (!typing) {
          if (target) setTarget(null);
          clearSelection();
        }
        return;
      }
      // 光标在右侧面板里：画布的单键快捷键（N、V、Delete……）不管那边。
      if (e.target instanceof Node && sideRef.current?.contains(e.target)) return;
      const mod = e.metaKey || e.ctrlKey;
      if (mod && e.key.toLowerCase() === "k" && !zoomed) {
        e.preventDefault();
        setSearchOpen((v) => !v);
        return;
      }
      if (mod && e.key === "." && !zoomed) {
        e.preventDefault();
        setHudCollapsed((c) => !c);
        return;
      }
      // 点了会话光标就在输入框里：还空着时，按住空格照样是拖画布。
      if (hudInput && !hudInput.value && e.key === " " && !mod && !e.altKey && !e.shiftKey) {
        e.preventDefault();
        panFrom.current = hudInput;
        setSpaceHeld(true);
        return;
      }
      // 1D 视图开着时画布的快捷键都不管（那是对话的地盘）。
      if (typing || zoomed) return;
      if (mod && (e.key === "=" || e.key === "+")) {
        e.preventDefault();
        moved();
        void flow.zoomIn({ duration: 160 });
      } else if (mod && e.key === "-") {
        e.preventDefault();
        moved();
        void flow.zoomOut({ duration: 160 });
      } else if (mod && e.key === "0") {
        e.preventDefault();
        moved();
        void flow.zoomTo(1, { duration: 200 });
      } else if (mod && e.key.toLowerCase() === "z") {
        e.preventDefault();
        if (e.shiftKey) redo();
        else undo();
      } else if (mod || e.altKey) {
        return;
      } else if (e.key === "Delete" || e.key === "Backspace") {
        // 选中了分区框或便签时按 Delete/Backspace 删掉（会话本身不通过 Backspace 误删）。
        const delZones = new Set(nodesRef.current.filter((n): n is ZoneNode => n.type === "zone" && !!n.selected).map((n) => n.data.zone.id));
        const delNotes = new Set(nodesRef.current.filter((n): n is NoteNode => n.type === "note" && !!n.selected).map((n) => n.data.note.id));
        if (delZones.size || delNotes.size) {
          e.preventDefault();
          commit((cur) => ({
            ...cur,
            zones: delZones.size ? cur.zones.filter((z) => !delZones.has(z.id)) : cur.zones,
            notes: delNotes.size ? cur.notes.filter((nt) => !delNotes.has(nt.id)) : cur.notes,
          }));
        }
      } else if (e.shiftKey && e.code === "Digit1") {
        e.preventDefault();
        showAll();
      } else if (e.key === " ") {
        e.preventDefault();
        setSpaceHeld(true);
      } else if (e.key === "v" || e.key === "V") setTool("select");
      else if (e.key === "h" || e.key === "H") setTool("hand");
      else if (e.key === "w" || e.key === "W") {
        e.preventDefault();
        focusNextWaiting();
      } else if (e.key === "f" || e.key === "F") {
        e.preventDefault();
        setTool((t) => (t === "zone" ? "select" : "zone"));
      } else if (e.key === "t" || e.key === "T") {
        e.preventDefault();
        setTool((t) => (t === "note" ? "select" : "note"));
      } else if (e.key === "m" || e.key === "M") setMinimap((m) => !m);
      else if (e.key === "?") setHelp((h) => !h);
      else if (e.key === "n" || e.key === "N") {
        e.preventDefault();
        focusNewChat(foregroundId());
      }
    };
    const onUp = (e: KeyboardEvent) => {
      if (e.key !== " ") return;
      setSpaceHeld(false);
      if (panFrom.current?.isConnected) panFrom.current.focus({ preventScroll: true });
      panFrom.current = null;
    };
    const onBlur = () => {
      setSpaceHeld(false);
      panFrom.current = null;
    };
    window.addEventListener("keydown", onKey);
    window.addEventListener("keyup", onUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [zoomed, sideShown, target, help, picker, searchOpen, wireMenu, tool, flow, undo, redo, showAll, moved, focusNewChat, clearSelection, commit, focusNextWaiting]);

  // ---- 底部输入框 ----
  const targetSession = target ? sessionOf(target.host, target.id) : null;
  const targetHost = target ? hosts.find((h) => h.id === target.host) : null;
  let hud: ReactNode;
  if (target && targetSession) {
    hud = (
      <>
        <HudChip
          mention={mention(target.host, targetHost?.name ?? target.host, target.id)}
          color={hostColor(target.host)}
          title={targetSession.title || "新对话"}
          status={statusAt(target.host, target.id)}
          onOpen={() => doOpen(target.host, target.id)}
          onClear={() => setTarget(null)}
        />
        <div data-session-input={cardKey(target.host, target.id)} className="flex min-h-0 flex-col">
          <GatewayScope host={target.host}>{renderSessionInput(targetSession)}</GatewayScope>
        </div>
      </>
    );
  } else {
    hud = renderNewChat((id) => {
      addMember(fg, id, false);
      doTarget(fg, id);
      focusTarget(fg, id);
      setToReveal(cardKey(fg, id));
    });
  }

  const zoomedSession = zoomed ? sessionOf(zoomed.host, zoomed.id) : null;
  // 1D 视图自己带输入框：底部那份先卸掉，同一个会话不挂两个输入框（草稿会互相盖）。
  if (zoomedSession) hud = null;

  const mentionTargets: MentionTarget[] = groups.flatMap((g) =>
    g.sessions.map((s) => ({ host: g.host.id, sessionId: s.id, title: s.title, status: g.host.app ? statusOf(g.host.app, s.id) : "idle" })),
  );
  const counts = mentionTargets.reduce(
    (n, t) => ({ running: n.running + (t.status === "running" ? 1 : 0), waiting: n.waiting + (t.status === "waiting" ? 1 : 0) }),
    { running: 0, waiting: 0 },
  );
  // 输入框里打 `@`（或点上面的快捷提及）：补全画布上的会话，名字高亮留在输入框里；发送时去掉
  // 提及、经那台主机自己的连接发过去——不切前台主机、不换目标。底部输入框和 1D 里都一样。
  const hostName = (id: string) => hosts.find((h) => h.id === id)?.name ?? id;
  const mentionItems = useCallback(
    (): MentionItem[] =>
      mentionTargets.map((t) => ({
        key: `${t.host}\n${t.sessionId}`,
        label: mention(t.host, hostName(t.host), t.sessionId),
        desc: t.title || "新对话",
        labelColor: hostColor(t.host),
        labelClassName: "sw-hand text-[16px] leading-none",
        dot: statusColor(t.status),
      })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [mentionTargets.map((t) => `${t.host}/${t.sessionId}/${t.status}/${t.title}`).join("|"), hosts],
  );
  const composerMentions = useMemo<ComposerMentions>(
    () => ({
      group: "画布上的会话",
      items: mentionItems,
      send: async (keys, message, images, mode) => {
        const failed: string[] = [];
        for (const key of keys) {
          const [host, id] = key.split("\n");
          const target = gatewayStore(host);
          if (!target) {
            store.reportError(new Error(`${hostName(host)} 没连上，发不过去`));
            failed.push(key);
            continue;
          }
          if (!(await target.send(id, message, images, mode))) failed.push(key);
          else flashSession(host, id);
        }
        return failed;
      },
      subscribe: (insert) => {
        inserters.current.add(insert);
        for (const key of pendingMentions.current.splice(0)) insert(key);
        return () => void inserters.current.delete(insert);
      },
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [mentionItems],
  );
  const onCanvas = useCallback(
    (host: string, id: string) => groups.some((g) => g.host.id === host && g.sessions.some((s) => s.id === id)),
    [groups],
  );
  const empty = groups.every((g) => g.sessions.length === 0) && snap.zones.length === 0 && snap.notes.length === 0;
  const searchEntries = useMemo<SpaceSearchEntry[]>(() => {
    const out: SpaceSearchEntry[] = [];
    for (const g of groups) {
      for (const s of g.sessions) {
        const k = cardKey(g.host.id, s.id);
        out.push({
          nodeId: sessionNodeId(g.host.id, s.id),
          kind: "session",
          badge: mention(g.host.id, g.host.name, s.id),
          title: s.title || "新对话",
          subtitle: s.home ? s.home.split("/").pop() || s.preset : s.preset,
          color: hostColor(g.host.id),
          host: g.host.id,
          sessionId: s.id,
        });
        for (const td of forks.todos.get(k) ?? []) {
          out.push({
            nodeId: sessionNodeId(g.host.id, s.id),
            kind: "todo",
            badge: "TODO",
            title: td.text,
            subtitle: `${mention(g.host.id, g.host.name, s.id)} · ${s.title || "新对话"}`,
            color: todoColor(td.status),
            host: g.host.id,
            sessionId: s.id,
          });
        }
      }
    }
    for (const z of snap.zones) {
      out.push({
        nodeId: `zone:${z.id}`,
        kind: "zone",
        badge: "分区",
        title: z.title,
        subtitle: "Zone",
        color: ex("#6965db"),
      });
    }
    for (const nt of snap.notes) {
      out.push({
        nodeId: `note:${nt.id}`,
        kind: "note",
        badge: "便签",
        title: nt.text.trim() || "空白便签",
        subtitle: "Note",
        color: ex("#e0a800"),
      });
    }
    return out;
  }, [groups, forks.todos, snap.zones, snap.notes]);

  /** 模式开关只画一个：右侧栏开着时在它的标签行最右（和经典界面同一个位置），不然在画布右上角。 */
  const switchedIn = useRef(false);
  useEffect(() => {
    switchedIn.current = true;
  }, []);
  const modeSwitch = <ModeSwitch mode="spatial" from={switchedIn.current ? undefined : ""} onPick={(id) => id === "" && openClassic(null)} />;

  return (
    <FeatureHostContext.Provider value={sideHost}>
    <ActionsContext.Provider value={actions}>
    <div ref={rootRef} className="sw-type flex min-h-0 min-w-0 flex-1">
      <div
        ref={(el) => {
          containerRef.current = el;
          setFlowEl(el);
        }}
        onPointerDownCapture={(e) => {
          focusRun.current++;
          // 小地图拖出来的平移没有事件可认（React Flow 当程序挪的）：按下就算自己动了。
          if (e.target instanceof Element && e.target.closest(".react-flow__minimap")) moved();
        }}
        onWheelCapture={(e) => {
          if (e.target instanceof Element && e.target.closest(".react-flow__minimap")) moved();
        }}
        className={`sw-flow relative min-h-0 min-w-0 flex-1 ${panning ? "sw-panning" : ""} ${tool === "zone" || tool === "note" ? "sw-drawing-tool" : ""} ${
          zoomed && !leavingZoom ? (splitOneD ? "sw-focus-split" : "sw-focus") : ""
        }`}
      >
        <ReactFlow<AnyNode, RoughEdgeType>
          nodes={nodes}
          edges={edges}
          nodeTypes={NODE_TYPES}
          edgeTypes={EDGE_TYPES}
          onNodesChange={onNodesChange}
          onInit={() => setViewportReady(true)}
          {...(savedView ? { defaultViewport: savedView } : {})}
          onMoveStart={(e) => {
            if (e) moved();
          }}
          onMoveEnd={(_e, view) => {
            if (userMoved.current) saveView(view);
          }}
          onNodeDragStart={onNodeDragStart}
          onNodeDrag={onNodeDrag}
          onNodeDragStop={onNodeDragStop}
          onNodeClick={onNodeClick}
          onNodeDoubleClick={onNodeDoubleClick}
          onPaneClick={() => {
            // 点空白只取消选中（React Flow 做）：输入框的目标留着，写了一半的话不会突然发成新对话。
            setPicker(false);
            setHelp(false);
          }}
          nodesDraggable={!panning && tool !== "zone" && tool !== "note"}
          elementsSelectable={!panning && tool !== "zone" && tool !== "note"}
          selectionKeyCode="Shift"
          multiSelectionKeyCode="Shift"
          nodesConnectable={false}
          // 删除归上面的快捷键（只删分区框 / 便签）：React Flow 自带的 Backspace 会把选中的会话卡从画面上拿掉。
          deleteKeyCode={null}
          zoomOnDoubleClick={false}
          // 触摸板像手机：两指滑 = 平移（带系统惯性）、两指捏 = 缩放；鼠标滚轮也是平移，按住 ⌘ 滚 = 缩放。
          // 按住拖（空白处 / 抓手 / 空格）照样能拖画布。
          panOnScroll
          panOnScrollMode={PanOnScrollMode.Free}
          panOnScrollSpeed={1}
          zoomOnScroll={false}
          zoomOnPinch
          zoomActivationKeyCode="Meta"
          minZoom={ZOOM_MIN}
          maxZoom={ZOOM_MAX}
          noDragClassName="nodrag"
          noPanClassName="nopan"
          proOptions={{ hideAttribution: true }}
        >
          <Background variant={BackgroundVariant.Dots} gap={24} size={1.2} color={ex("#dcdce2")} />
          {minimap && (
            <MiniMap
              position="bottom-right"
              pannable
              zoomable
              nodeColor={(n) =>
                n.type === "session"
                  ? statusColor((n as SessionNode).data.status)
                  : n.type === "agent"
                    ? agentColor((n as AgentNode).data.status)
                    : "rgba(173,181,189,0.35)"
              }
              nodeStrokeWidth={0}
              maskColor="rgba(248,249,250,0.7)"
              style={{ width: 180, height: 116, marginBottom: 64 }}
            />
          )}
        </ReactFlow>
        {/* 全局的笔：哪里在写字就飞过去（handwrite.tsx） */}
        <PenLayer />

        {/* Excalidraw 式画框 / 贴便签工具态（F / T）：按住拖出矩形，或单击按默认大小放下 */}
        {(tool === "zone" || tool === "note") && !zoomed && (
          <div
            // 在画布之上、工具栏和输入框（z-10）之下：画框时照样能点工具栏换工具、在输入框里打字。
            className="absolute inset-0 z-[9] cursor-crosshair"
            onPointerDown={(e) => {
              if (e.button !== 0) return;
              const el = containerRef.current;
              const rect = el?.getBoundingClientRect();
              if (!el || !rect) return;
              const s = cssScale(el, rect);
              const sx = (e.clientX - rect.left) / s;
              const sy = (e.clientY - rect.top) / s;
              setDrawBox({ sx, sy, cx: sx, cy: sy });
              e.currentTarget.setPointerCapture(e.pointerId);
            }}
            onPointerMove={(e) => {
              if (!drawBoxRef.current) return;
              const el = containerRef.current;
              const rect = el?.getBoundingClientRect();
              if (!el || !rect) return;
              const s = cssScale(el, rect);
              const cx = (e.clientX - rect.left) / s;
              const cy = (e.clientY - rect.top) / s;
              setDrawBox((cur) => (cur ? { ...cur, cx, cy } : null));
            }}
            onPointerUp={() => {
              const box = drawBoxRef.current;
              setDrawBox(null);
              if (!box) return;
              const el = containerRef.current;
              const rect = el?.getBoundingClientRect();
              if (!el || !rect) return;
              const s = cssScale(el, rect);
              const p1 = flow.screenToFlowPosition({ x: rect.left + Math.min(box.sx, box.cx) * s, y: rect.top + Math.min(box.sy, box.cy) * s });
              const p2 = flow.screenToFlowPosition({ x: rect.left + Math.max(box.sx, box.cx) * s, y: rect.top + Math.max(box.sy, box.cy) * s });
              const dragPx = Math.hypot(box.cx - box.sx, box.cy - box.sy);
              if (tool === "zone") {
                if (dragPx >= 36) createZone({ x: p1.x, y: p1.y, w: p2.x - p1.x, h: p2.y - p1.y });
                else createZone({ x: p1.x - ZONE_DEFAULT_W / 2, y: p1.y - ZONE_DEFAULT_H / 2 });
              } else {
                if (dragPx >= 30) createNote({ x: p1.x, y: p1.y, w: p2.x - p1.x, h: p2.y - p1.y });
                else createNote({ x: p1.x - NOTE_DEFAULT_W / 2, y: p1.y - NOTE_DEFAULT_H / 2 });
              }
              setTool("select");
            }}
          >
            {drawBox && (
              <div
                className="pointer-events-none absolute rounded-[12px] border-2 border-dashed"
                style={{
                  left: Math.min(drawBox.sx, drawBox.cx),
                  top: Math.min(drawBox.sy, drawBox.cy),
                  width: Math.max(4, Math.abs(drawBox.cx - drawBox.sx)),
                  height: Math.max(4, Math.abs(drawBox.cy - drawBox.sy)),
                  borderColor: tool === "zone" ? ex("#6965db") : ex("#e0a800"),
                  background: tool === "zone" ? withAlpha(ex("#6965db"), "14") : withAlpha(ex("#fff9db"), "73"),
                }}
              />
            )}
          </div>
        )}

        {/* 拉线传话实时跟随手绘虚线箭头 */}
        {wiring && (
          <svg aria-hidden className="pointer-events-none absolute inset-0 z-[25] size-full overflow-visible">
            {roughLine(`M ${Math.round(wiring.sx)} ${Math.round(wiring.sy)} L ${Math.round(wiring.cx)} ${Math.round(wiring.cy)}`, seedOf("wire"), ex("#6965db"), 2, 0.9).map((p, i) => (
              <path key={i} d={p.d} fill="none" stroke={p.stroke} strokeWidth={p.strokeWidth} strokeDasharray="7 6" strokeLinecap="round" />
            ))}
            <circle cx={wiring.cx} cy={wiring.cy} r={wiring.hoverId ? 7 : 4} fill={ex("#6965db")} opacity={wiring.hoverId ? 0.95 : 0.7} />
          </svg>
        )}

        {/* 左上：红绿灯 + 标题 + 统计 / 主机（整条能拖窗口） */}
        <TopLeft>
          <TitleBlock
            hosts={hosts}
            running={counts.running}
            waiting={counts.waiting}
            onConnect={(id) => void openGateway(id).catch((e) => store.reportError(e))}
            onNewChat={focusNewChat}
            onJumpWaiting={focusNextWaiting}
          />
        </TopLeft>
        {/* 整条顶栏都能拖窗口；岛自己接指针。 */}
        <div className="pointer-events-none absolute inset-x-0 top-0 z-[5] h-12" data-tauri-drag-region />
        {/* 右上：模式开关 + 帮助。和经典界面的「模式开关 + 侧边面板按钮」同一个位置，切换时开关不挪。 */}
        <div className="absolute right-3 top-2 z-30 flex items-center gap-2">
          {!sideShown && modeSwitch}
          <HelpButton open={help} onToggle={() => setHelp((h) => !h)} />
        </div>

        {/* 顶部居中：工具栏（窄窗口挪到标题下面一行） */}
        <div data-sw-chrome className={`pointer-events-none absolute inset-x-0 z-10 flex justify-center ${fit.low ? "top-[78px]" : "top-[10px]"}`}>
          <div className="pointer-events-auto relative">
            <Toolbar
              tool={tool}
              onTool={setTool}
              filter={filter}
              onFilter={setFilter}
              counts={counts}
              selectedCount={selectedSessions.length}
              onNewChat={() => focusNewChat(foregroundId())}
              onPick={() => setPicker((p) => !p)}
              onSearch={() => setSearchOpen(true)}
              onTidy={tidy}
              onJumpWaiting={focusNextWaiting}
              minimap={minimap}
              onMinimap={() => setMinimap((m) => !m)}
              filters={fit.filters}
            />
            {picker && (
              <div className="absolute left-1/2 top-12 -translate-x-1/2">
                <SessionPicker
                  hosts={hosts}
                  onCanvas={onCanvas}
                  onPick={(host, s) => {
                    addMember(host, s.id);
                    setPicker(false);
                    setToReveal(cardKey(host, s.id));
                  }}
                  onClose={() => setPicker(false)}
                />
              </div>
            )}
          </div>
        </div>

        {/* 多选批量操作栏（⇧ 拖拽框选 / ⇧ 点击多张会话时浮出） */}
        <SelectionBar
          count={selectedSessions.length}
          onTidy={tidy}
          onWrapZone={wrapSelectedInZone}
          onMentionAll={mentionSelected}
          onHideAll={hideSelected}
          onClear={clearSelection}
          low={fit.low}
        />

        {/* 视野外有「等你处理」的会话：屏幕边缘指示胶囊，点一下直接飞过去 */}
        <OffscreenWaitings nodes={nodes} containerRef={containerRef} onJump={focusSession} />

        {/* 左下：缩放 + 撤销 */}
        {fit.corner && (
          <div data-sw-chrome className="pointer-events-none absolute bottom-4 left-4 z-10 flex gap-2">
            {/* 滑杆 / 100% 也是自己动了视口；「全景」在 showAll 里再改回去 */}
            <div className="contents" onPointerDownCapture={moved} onKeyDownCapture={moved}>
              <ZoomIsland onFit={showAll} slider={fit.slider} />
            </div>
            <HistoryIsland canUndo={past.length > 0} canRedo={future.length > 0} onUndo={undo} onRedo={redo} />
          </div>
        )}

        {empty && <EmptyHint />}

        {/* 底部固定的输入框：画布怎么缩放都 1:1 待在这。支持 ⌘. 收起为极简胶囊纯观战。 */}
        {hud && !hudCollapsed && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex pb-1 pr-6" style={{ paddingLeft: fit.hudLeft }}>
            <div ref={hudRef} className="sw-hud pointer-events-auto flex max-h-[70%] w-full max-w-[780px] flex-col">
              <MentionBar
                hosts={hosts}
                sessions={mentionTargets}
                target={target}
                newChatHost={fg}
                onHost={focusNewChat}
                onSession={insertMention}
                onFocus={focusSession}
                onClear={() => setTarget(null)}
                onCollapseHud={() => setHudCollapsed(true)}
              />
              <ComposerMentionsContext.Provider value={composerMentions}>{hud}</ComposerMentionsContext.Provider>
            </div>
          </div>
        )}
        {hud && hudCollapsed && (
          <div data-sw-chrome className="pointer-events-none absolute inset-x-0 bottom-4 z-10 flex justify-center">
            <button
              type="button"
              title="展开底部输入区（⌘.）"
              onClick={() => setHudCollapsed(false)}
              className="sw-island enter-fade pointer-events-auto flex h-9 items-center gap-2 rounded-full bg-white px-4 text-[13.5px] text-ink-2 hover:bg-[#f1f0ff] hover:text-[#4a47b1]"
            >
              <MessageSquare size={14} className="text-[#6965db]" />
              <span>{target && targetSession ? `发给 ${mention(target.host, targetHost?.name ?? target.host, target.id)}` : "展开输入框"}</span>
              <kbd className="rounded border border-[#dee2e6] px-1 font-mono text-[11px] text-ink-4">⌘.</kbd>
            </button>
          </div>
        )}

        {/* 空间快速搜索（⌘K） */}
        {searchOpen && (
          <SpaceSearch
            entries={searchEntries}
            onPick={(it) => {
              moved();
              void flow.fitView({ nodes: [{ id: it.nodeId }], padding: 0.45, maxZoom: 1, duration: 320 });
              if (it.host && it.sessionId) {
                doTarget(it.host, it.sessionId);
                flashSession(it.host, it.sessionId);
              }
            }}
            onClose={() => setSearchOpen(false)}
          />
        )}

        {/* 拉线传话菜单 */}
        {wireMenu && (
          <WireMenu
            wire={wireMenu}
            onSendSummary={() => {
              if (!wireMenu.summary) return;
              const text = `[来自 ${wireMenu.fromMention} 的同步]\n${wireMenu.summary}`;
              const gs = gatewayStore(wireMenu.toHost);
              if (!gs) return void store.reportError(new Error(`${hostName(wireMenu.toHost)} 没连上`));
              void gs.send(wireMenu.toId, text, [], "auto").then((ok) => {
                if (ok) flashSession(wireMenu.toHost, wireMenu.toId);
              });
            }}
            onFillPrompt={() => {
              if (!wireMenu.summary) return;
              doTarget(wireMenu.toHost, wireMenu.toId);
              insertNoteText(`[参考 ${wireMenu.fromMention}]\n${wireMenu.summary}\n\n`);
            }}
            onMentionOnly={() => {
              setHudCollapsed(false);
              window.setTimeout(() => insertMention(wireMenu.toHost, wireMenu.toId), 20);
            }}
            onClose={() => setWireMenu(null)}
          />
        )}

        {/* 画布里的输入框（底部 / 1D）套手绘边：输入框是经典界面那一个，只换皮。 */}
        <ComposerFrames root={flowEl} />

        {zoomed && zoomedSession && (
          <OneD
            key={`${zoomed.host}/${zoomed.id}/${zoomed.agentId ?? ""}`}
            from={zoomed.from}
            mention={mention(zoomed.host, hosts.find((h) => h.id === zoomed.host)?.name ?? zoomed.host, zoomed.id)}
            color={hostColor(zoomed.host)}
            title={zoomedSession.title || "新对话"}
            status={statusAt(zoomed.host, zoomed.id)}
            agent={zoomed.agentId}
            split={splitOneD}
            panels={side && !side.shown && zoomKey === cardKey(side.host, side.id) ? side.panes.kinds.length : 0}
            onPanels={() => setSide((cur) => cur && { ...cur, shown: true })}
            narrow={sideShown}
            onToggleSplit={() => setSplitOneD((v) => !v)}
            onLeave={() => setLeavingZoom(true)}
            onClose={() => {
              const closing = zoomed;
              setLeavingZoom(false);
              setZoomed(null);
              if (closing) flashSession(closing.host, closing.id);
            }}
            closeRef={closeZoom}
          >
            {(close, showing, onShow) => (
              <GatewayScope host={zoomed.host}>
                {zoomed.agentId ? (
                  <SubagentPage session={zoomedSession} agentId={zoomed.agentId} onBack={() => setZoomed({ ...zoomed, agentId: null, from: null })} windowControls={null} />
                ) : (
                  <ComposerMentionsContext.Provider value={composerMentions}>
                    <OneDStage threadId={zoomed.id} person={personOf(zoomedSession, zoomKey!)} showing={showing} onShow={onShow}>{renderSession(zoomedSession, close)}</OneDStage>
                  </ComposerMentionsContext.Provider>
                )}
              </GatewayScope>
            )}
          </OneD>
        )}
      </div>
      {/* 右侧面板：把画布 / 1D 挤窄，不盖在上面。收起时宽度归零，里面还挂着、宽度不变（不重排、画面不断）。 */}
      {side && sideSession && (
        <div
          ref={sideRef}
          data-sw-side
          inert={!sideShown}
          className="flex min-h-0 shrink-0 overflow-hidden"
          style={{ width: sideShown ? sideW : 0 }}
        >
          <SplitDivider
            measureRef={rootRef}
            onRatio={setSideRatio}
            onCommit={saveSideRatio}
            defaultRatio={rootWidth ? 1 - sideWidth(rootWidth, null) / rootWidth : undefined}
          />
          <div className={`flex min-h-0 shrink-0 ${sideShown ? "enter-fade" : ""}`} style={{ width: sideW - 1 }}>
            <SidePanels
              session={sideSession}
              panes={side.panes}
              // 「再开一页」里也有画布：和别处点开一样走 openRef（MCP App 摆到画布上，不在栏里再挂一份）。
              onFront={(kind) => openRef.current({ host: side.host, threadId: side.id, open: "panel", kind })}
              onClose={(kind) => setSide((cur) => closeSide(cur, kind))}
              fileTarget={side.file}
              onFileHandled={() => setSide((cur) => cur && { ...cur, file: null })}
              subagentTarget={side.subagent}
              finding={side.finding}
              onFinding={(finding) => setSide((cur) => cur && { ...cur, finding })}
              sideToggle={
                <div className="flex shrink-0 items-center gap-2">
                  {modeSwitch}
                  <IconButton icon={PanelRight} label="收起侧边面板（Esc）" size={15} onClick={() => setSide(hideSide)} className="size-7" />
                </div>
              }
            />
          </div>
        </div>
      )}
    </div>
    </ActionsContext.Provider>
    </FeatureHostContext.Provider>
  );
}

/** 打开 / 发给时要和「当前前台」比，但回调里不想因为前台变了就重建：直接读一次。 */
function foregroundId(): string {
  return store.client.gatewayId ?? "local";
}

type TodoItem = { status: TodoStatus; text: string };
type Forks = { todos: Map<string, TodoItem[]>; apps: Map<string, AppUse[]> };

/**
 * 画布上各会话分叉出去的东西（键 `cardKey`）：TODO（最近一次 todo_write）和用过的应用。
 * 订阅各台 store，只有哪个会话的清单 / 应用变了才出新对象（流式增量不让画布重排）。
 */
function useForks(groups: Group[]): Forks {
  const want = groups.flatMap((g) => (g.host.store ? g.sessions.map((s) => `${g.host.id}/${s.id}`) : [])).join(",");
  const hostKey = [...new Set(groups.map((g) => g.host.id))].join("\n");
  const last = useRef<{ key: string; value: Forks } | null>(null);
  const subscribe = useCallback(
    (fn: () => void) => {
      const offs = hostKey ? hostKey.split("\n").map((id) => gatewayStore(id)?.subscribe(fn)) : [];
      return () => offs.forEach((off) => off?.());
    },
    [hostKey],
  );
  const snapshot = useCallback(() => {
    const todos = new Map<string, TodoItem[]>();
    const apps = new Map<string, AppUse[]>();
    const parts: string[] = [];
    for (const item of want ? want.split(",") : []) {
      const [host, id] = item.split("/");
      const thread = gatewayStore(host)?.getThread(id);
      if (!thread) continue;
      const live = liveOf(thread);
      const k = cardKey(host, id);
      if (live.todos.length) todos.set(k, live.todos);
      if (live.apps.length) apps.set(k, live.apps);
      parts.push(
        `${k}:${live.todos.map((t) => `${t.status}/${t.text}`).join("|")}#${live.apps
          .map((a) => `${a.kind}/${a.server}/${a.calls}/${a.running}/${a.recent[0]?.id}/${a.recent[0]?.status}/${a.url}/${a.shot?.itemId}`)
          .join("|")}`,
      );
    }
    const key = parts.join("\n");
    if (last.current?.key === key) return last.current.value;
    last.current = { key, value: { todos, apps } };
    return last.current.value;
  }, [want]);
  return useSyncExternalStore(subscribe, snapshot);
}

/** 分叉卡的大小（摆放、算占地用）。 */
function sizeOf(n: TodoNode | AppNode | AgentNode): { w: number; h: number } {
  if (n.type === "todo") return { w: TODO_W, h: TODO_H };
  if (n.type === "app") {
    const use = n.data.use;
    if (!use) return { w: 88, h: 40 };
    if (n.data.folded) return { w: FOLD_W, h: FOLD_H };
    if (use.kind === "browser") return { w: BROWSER_W, h: BROWSER_H };
    if (n.data.panel) return n.data.panel === CANVAS_PANEL ? { w: BOARD_W, h: BOARD_H } : { w: EMBED_W, h: EMBED_H };
    return { w: APP_W, h: use.kind === "cua" ? CUA_H : APP_H };
  }
  return n.data.agentId === null ? { w: 88, h: 40 } : { w: AGENT_W, h: AGENT_H };
}


/**
 * 视野外还在「等你处理」的会话：在屏幕边缘标方向。单独一个组件自己订视口——平移 / 缩放每一帧
 * 都会变，订在 Workspace 上整张画布（连输入框、提及表）每帧跟着重渲染。
 */
function OffscreenWaitings({
  nodes,
  containerRef,
  onJump,
}: {
  nodes: AnyNode[];
  containerRef: RefObject<HTMLDivElement | null>;
  onJump: (host: string, id: string) => void;
}) {
  const viewport = useViewportStore((v) => v.transform);
  const items = useMemo<OffscreenWaiting[]>(() => {
    const cw = containerRef.current?.clientWidth || 1200;
    const ch = containerRef.current?.clientHeight || 800;
    const [vx, vy, vz] = viewport;
    const out: OffscreenWaiting[] = [];
    for (const n of nodes) {
      if (n.type !== "session" || n.data.status !== "waiting") continue;
      const w = n.width ?? CARD_W;
      const h = n.height ?? CARD_H;
      const left = n.position.x * vz + vx;
      const right = (n.position.x + w) * vz + vx;
      const top = n.position.y * vz + vy;
      const bottom = (n.position.y + h) * vz + vy;
      if (right >= 24 && left <= cw - 24 && bottom >= 56 && top <= ch - 90) continue;
      const sx = (n.position.x + w / 2) * vz + vx;
      const sy = (n.position.y + h / 2) * vz + vy;
      const dx = sx - cw / 2;
      const dy = sy - ch / 2;
      let dir: OffscreenWaiting["dir"];
      let pct: number;
      if (Math.abs(dx / cw) > Math.abs(dy / ch)) {
        dir = dx < 0 ? "left" : "right";
        pct = Math.max(16, Math.min(82, (sy / ch) * 100));
      } else {
        dir = dy < 0 ? "top" : "bottom";
        pct = Math.max(16, Math.min(84, (sx / cw) * 100));
      }
      out.push({ host: n.data.host, sessionId: n.data.sessionId, mention: n.data.mention, title: n.data.title, dir, pct });
    }
    return out;
  }, [nodes, viewport, containerRef]);
  return <OffscreenWaitingBar items={items} onJump={onJump} />;
}

// ---- 摆放：每张会话要画什么、占多大（planCards）→ 定位（layout.ts 的 settle）→ 画成节点（buildNodes） ----

type Kid = TodoNode | AppNode | AgentNode;

/** 分叉出去的一张卡：在哪一块里、离那块左上角多远；`block = null` 是用户自己拖过的，照 `node.position`。 */
interface PlacedKid {
  node: Kid;
  block: string | null;
  dx: number;
  dy: number;
}

/** 一张会话卡这一刻要画的东西。`need` / `blocks` 给定位用。 */
interface CardPlan extends SettleCard {
  host: Host;
  session: SessionSummary;
  /** 同一台主机上画布里的会话（认来源用）。 */
  siblings: SessionSummary[];
  size: Footprint;
  status: CardStatus;
  dimmed: boolean;
  kids: PlacedKid[];
}

/** 分叉出去的卡还没定位的样子：每张在哪一块里，每一块默认摆哪。 */
interface Forked {
  kids: { node: Kid; block: string; dy?: number }[];
  blocks: Block[];
  /** 收在「+N」里没画出来的：地方照样留着，换谁显示都不用重新找。 */
  held: { block: string; branch: string }[];
}

/** 展开 TODO 时多出来的那几行。 */
const TODOS_MORE = "todos+";
/** TODO 那一列按放满算高：条数变了，下面的卡不用跟着挪。 */
const TODOS_H = TODO_MAX * (TODO_H + TODO_GAP) - TODO_GAP;

function planCards(
  groups: Group[],
  layout: Layout,
  agents: Map<string, AgentChip[]>,
  forks: Forks,
  filter: Filter,
  saved: BranchState,
  opened: Record<string, string[]>,
  expandedForks: { todos: Set<string>; agents: Set<string>; apps: Set<string> },
  joinedAt: Record<string, number>,
): CardPlan[] {
  const all = groups.flatMap((g) => g.sessions.map((s) => ({ g, s, key: cardKey(g.host.id, s.id) })));
  const appsOf = shareAppEntries(
    all.map(({ g, s, key }) => ({ host: g.host.id, id: s.id, key, cwd: s.cwd, entries: appEntries(g.host.id, forks.apps.get(key) ?? [], opened[key] ?? []) })),
    saved,
    joinedAt,
  );
  return all.map(({ g, s, key }) => {
    const host = g.host.id;
    const status = g.host.app ? statusOf(g.host.app, s.id) : "idle";
    const dimmed = filter !== "all" && status !== filter;
    const size = cardSize(layout, key);
    const savedOf = (branch: string) => saved[branchKey(key, branch)];
    const parts = [
      todoForks(host, s.id, forks.todos.get(key) ?? [], dimmed, size, expandedForks.todos.has(key), status === "running" || status === "waiting"),
      agentForks(host, s.id, agents.get(key) ?? [], dimmed, size, expandedForks.agents.has(key)),
      appForks(host, s.id, appsOf.get(key) ?? [], dimmed, size, (forks.todos.get(key)?.length ?? 0) > 0, savedOf, expandedForks.apps.has(key)),
    ];
    const used = new Set(parts.flatMap((p) => p.held.filter((h) => savedOf(h.branch)?.x === undefined).map((h) => h.block)));
    const kids: PlacedKid[] = [];
    for (const { node, block, dy = 0 } of parts.flatMap((p) => p.kids)) {
      const at = savedOf(node.data.branch);
      // 关掉的不画，直到有新动静（签名变了）。
      if (at?.closed === node.data.sig) continue;
      // 拉过的大小也照拉过的（折叠成小标签的不认，展开回来再用）。
      const sz = sizeOf(node);
      const folded = node.type === "app" && node.data.folded;
      const sized = { ...node, width: folded ? sz.w : (at?.w ?? sz.w), height: folded ? sz.h : (at?.h ?? sz.h) };
      if (at?.x !== undefined && at.y !== undefined) kids.push({ node: { ...sized, position: { x: at.x, y: at.y } }, block: null, dx: 0, dy: 0 });
      else {
        kids.push({ node: sized, block, dx: 0, dy });
        used.add(block);
      }
    }
    const blocks = parts.flatMap((p) => p.blocks).filter((b) => used.has(b.id));
    return { key, host: g.host, session: s, siblings: g.sessions, size, status, dimmed, kids, blocks, need: needOf(size, blocks) };
  });
}

/** 便签和用户自己拖过的分叉：自动找位置时要避开的。 */
function extraRects(plans: CardPlan[], layout: Layout, notes: NoteItem[]): Rect[] {
  const out: Rect[] = notes.map(({ x, y, w, h }) => ({ x, y, w, h }));
  for (const p of plans) {
    const at = layout[p.key];
    if (at?.x === undefined || at.y === undefined) continue;
    for (const { node, block } of p.kids)
      if (block === null) out.push({ x: at.x + node.position.x, y: at.y + node.position.y, w: node.width ?? CARD_W, h: node.height ?? CARD_H });
  }
  return out;
}

/** 整理时每张会话连同分叉要多大地方。 */
const needIn = (plans: CardPlan[]) => {
  const need = new Map(plans.map((p) => [p.key, p.need]));
  return (key: string): Footprint => need.get(key) ?? cardNeed({ w: CARD_W, h: CARD_H });
};

/** 只整理这几张：避开别的会话、它们的分叉和便签。 */
function tidyKeys(keys: string[], plans: CardPlan[], cur: Snapshot): Layout {
  const rest = plans.filter((p) => !keys.includes(p.key));
  return tidySelection(keys, cur.layout, needIn(plans), takenRects(rest, cur.layout, extraRects(rest, cur.layout, cur.notes)));
}

function buildNodes(
  plans: CardPlan[],
  layout: Layout,
  target: { host: string; id: string } | null,
  /** 缩远了：分叉收起来，只留会话。 */
  far: boolean,
  saved: BranchState,
  zones: ZoneItem[],
  notes: NoteItem[],
  autoEditZone: string | null,
  autoEditNote: string | null,
  returningKeys: Set<string>,
): AnyNode[] {
  const out: AnyNode[] = [];
  const savedKeys = Object.keys(saved);
  const at = (p: CardPlan): XY => ({ x: layout[p.key]?.x ?? 0, y: layout[p.key]?.y ?? 0 });
  // 先挂底层分区框（统计落在框内的会话数与状态）。zIndex 压到 -1000：React Flow 选中节点会抬
  // 1000（elevateNodesOnSelect），选中的框也还在卡片（1）下面，框里的卡照样点得到。
  for (const z of zones) {
    let count = 0;
    let running = 0;
    let waiting = 0;
    for (const p of plans) {
      if (!insideZone(z, { ...at(p), ...p.size })) continue;
      count++;
      if (p.status === "running") running++;
      else if (p.status === "waiting") waiting++;
    }
    out.push({
      id: `zone:${z.id}`,
      type: "zone",
      position: { x: z.x, y: z.y },
      width: z.w,
      height: z.h,
      zIndex: -1000,
      dragHandle: ".sw-zone-drag",
      data: { zone: z, count, running, waiting, autoEdit: z.id === autoEditZone },
    });
  }
  for (const p of plans) {
    const { key, session: s } = p;
    const host = p.host.id;
    const prefix = `${key}\n`;
    const hasCustomBranches = savedKeys.some((bk) => {
      if (!bk.startsWith(prefix)) return false;
      const v = saved[bk];
      return v && (v.x !== undefined || v.y !== undefined || v.closed !== undefined);
    });
    out.push({
      id: sessionNodeId(host, s.id),
      type: "session",
      position: at(p),
      // 会话能拉大小（拉大了气泡跟着变大，多露几行）。
      width: p.size.w,
      height: p.size.h,
      zIndex: 1,
      data: {
        host,
        sessionId: s.id,
        mention: `@${hostLabel(host, p.host.name)}:${handleOf(host, s.id)}`,
        status: p.status,
        title: s.title,
        preset: s.preset,
        presetId: s.presetId,
        home: s.chat ? "" : s.home,
        origin: originOf(s, p.siblings),
        subagents: s.subagentsRunning,
        updatedAt: s.updatedAt,
        targeted: !!target && target.host === host && target.id === s.id,
        dimmed: p.dimmed,
        hasCustomBranches,
        returning: returningKeys.has(key),
        person: personOf(s, key),
      },
    });
    if (far) continue;
    const forks = layout[key]?.forks ?? {};
    for (const { node, block, dx, dy } of p.kids) {
      const f = block === null ? null : forks[block];
      out.push(f ? ({ ...node, position: { x: f.x + dx, y: f.y + dy } } as AnyNode) : node);
    }
  }
  // 空间便签（zIndex: 1）
  for (const nt of notes) {
    out.push({
      id: `note:${nt.id}`,
      type: "note",
      position: { x: nt.x, y: nt.y },
      width: nt.w,
      height: nt.h,
      zIndex: 1,
      data: { note: nt, autoEdit: nt.id === autoEditNote },
    });
  }
  return out;
}

/** 放不下时留哪几个：按 `rank` 挑，挑完仍按原来的先后摆——状态变了换的是显示谁，不是换位子。 */
function pick<T>(items: T[], n: number, rank: (t: T) => number): Set<T> {
  return new Set(
    items
      .map((t, i) => ({ t, i }))
      .sort((a, b) => rank(a.t) - rank(b.t) || a.i - b.i)
      .slice(0, n)
      .map((x) => x.t),
  );
}

/**
 * 会话下面那一排子代理（小孩）：按派出的先后坐位子（`agent#0`、`agent#1`…），放不下先显示在跑的，
 * 最后一个位子写「+N」（支持原地展开 / 收起）。
 */
function agentForks(host: string, sessionId: string, chips: AgentChip[], dimmed: boolean, card: Footprint, expanded: boolean): Forked {
  const over = chips.length > AGENT_MAX;
  const keep = over && !expanded ? pick(chips, AGENT_MAX - 1, (c) => AGENT_RANK[c.status]) : new Set(chips);
  const shown = chips.filter((c) => keep.has(c));
  const more = !over ? 0 : expanded ? -1 : chips.length - shown.length;
  // 一排铺满会话的宽度；放不下就挨着排（至少留 12 的空）。
  const step = Math.max(AGENT_W + 12, AGENT_W + (card.w - AGENT_MAX * AGENT_W) / (AGENT_MAX - 1));
  const out: Forked = { kids: [], blocks: [], held: [] };
  const seat = (data: AgentNode["data"]) => {
    const i = out.kids.length;
    const block = `agent#${i}`;
    out.blocks.push({ id: block, rect: { x: i * step, y: card.h + AGENT_GAP, w: AGENT_W, h: AGENT_H } });
    out.kids.push({
      block,
      node: { id: `agent:${host}:${sessionId}:${data.branch}`, type: "agent", parentId: sessionNodeId(host, sessionId), position: { x: 0, y: 0 }, zIndex: 1, data },
    });
  };
  for (const c of shown)
    seat({
      host,
      sessionId,
      branch: `agent:${c.agentId}`,
      sig: c.status,
      agentId: c.agentId,
      role: c.role,
      description: c.description,
      status: c.status,
      doing: c.doing,
      message: c.message,
      more: 0,
      dimmed,
    });
  if (more !== 0)
    seat({
      host,
      sessionId,
      branch: more > 0 ? "agent:+" : "agent:collapse",
      sig: String(more),
      agentId: null,
      role: "",
      description: "",
      status: "idle",
      doing: null,
      message: null,
      more,
      dimmed,
    });
  return out;
}

/** 一张应用卡：用过的应用；带界面的 App 有 `panel`；按项目共用的那张带 `share`。 */
type AppEntry = { use: AppUse; panel: string | null; share?: { sharers: AppSharer[]; activeSessionId: string } };

/** 一个会话的应用卡：用过的应用 + 在画布上「打开」过的 App 界面（还没调用过也有卡）。 */
function appEntries(host: string, uses: AppUse[], opened: string[]): AppEntry[] {
  const panelOf = (u: AppUse) => (u.kind === "mcp" ? (u.recent.map((it) => toolPanelFor(it.name, it.arguments, host)).find(Boolean) ?? null) : null);
  const all: AppEntry[] = uses.map((u) => ({ use: u, panel: panelOf(u) }));
  for (const kind of opened) {
    if (all.some((a) => a.panel === kind)) continue;
    const server = decodeURIComponent(kind.split(":")[1] ?? "");
    const at = all.findIndex((a) => a.use.kind === "mcp" && a.use.server === server);
    if (at >= 0) all[at] = { ...all[at], panel: kind };
    else all.push({ use: { kind: "mcp", server, calls: 0, running: false, recent: [], url: null, shot: null, at: 0 }, panel: kind });
  }
  return all;
}

/**
 * 带界面的 MCP App 按项目一份（同主机 + 同目录 + 同界面，内容和 Agent 的实时调用都按这个键走，
 * 见 mcp-apps/routing.ts）：画布上只挂一张，同项目别的用过它的会话只连线过去。
 * - 挂在谁下面：拖过 / 拉过这张卡的会话优先（卡不跳），再按进画布的先后（最早的）；
 * - 卡上的次数、在跑、最近调用合起来算；`sig` 跟着合起来的次数变，项目里谁再调都会让关掉的卡重新出来；
 * - 界面自己发起的调用记在最近在用它的会话上。
 */
function shareAppEntries(
  sessions: { host: string; id: string; key: string; cwd: string; entries: AppEntry[] }[],
  saved: BranchState,
  joinedAt: Record<string, number>,
): Map<string, AppEntry[]> {
  const out = new Map(sessions.map((s) => [s.key, s.entries]));
  const byProject = new Map<string, { host: string; id: string; key: string; entry: AppEntry }[]>();
  for (const s of sessions)
    for (const entry of s.entries) {
      if (!entry.panel) continue;
      const pk = `${s.host}\n${s.cwd}\n${entry.panel}`;
      byProject.set(pk, [...(byProject.get(pk) ?? []), { host: s.host, id: s.id, key: s.key, entry }]);
    }
  for (const list of byProject.values()) {
    if (list.length < 2) continue;
    const kind = list[0].entry.panel!;
    const branch = `app:${list[0].entry.use.kind}:${list[0].entry.use.server}`;
    const placed = (k: string) => {
      const v = saved[branchKey(k, branch)];
      return !!v && (v.x !== undefined || v.w !== undefined);
    };
    const owner = [...list].sort(
      (a, b) =>
        Number(placed(b.key)) - Number(placed(a.key)) ||
        (joinedAt[a.key] ?? Infinity) - (joinedAt[b.key] ?? Infinity) ||
        (a.key < b.key ? -1 : 1),
    )[0];
    const uses = list.map((x) => x.entry.use);
    const active = [...list].sort((a, b) => Number(b.entry.use.running) - Number(a.entry.use.running) || b.entry.use.at - a.entry.use.at)[0];
    const use: AppUse = {
      ...owner.entry.use,
      calls: uses.reduce((n, u) => n + u.calls, 0),
      running: uses.some((u) => u.running),
      recent: uses
        .flatMap((u) => u.recent)
        .sort((a, b) => b.startedAt - a.startedAt)
        .slice(0, 2),
      at: Math.max(...uses.map((u) => u.at)),
    };
    const sharers = list.filter((x) => x !== owner).map((x) => ({ key: x.key, nodeId: sessionNodeId(x.host, x.id), running: x.entry.use.running }));
    for (const x of list) {
      const entries = out.get(x.key)!;
      out.set(
        x.key,
        x === owner
          ? entries.map((e) => (e.panel === kind ? { use, panel: kind, share: { sharers, activeSessionId: active.id } } : e))
          : entries.filter((e) => e.panel !== kind),
      );
    }
  }
  return out;
}

/**
 * TODO：会话右边那一列，按计划的顺序从顶上往下排——做到哪只换样子，不换行。
 * 多了先留在做 / 等你的，收成「+N 项」（支持原地展开：多出来的行是另一块，另找地方）。
 */
function todoForks(host: string, sessionId: string, items: TodoItem[], dimmed: boolean, card: Footprint, expanded: boolean, busy: boolean): Forked {
  const out: Forked = { kids: [], blocks: [], held: [] };
  if (!items.length) return out;
  // 全做完、人也停下来了：收成一个小标签（和 1D 那张纸一样），点开再看。
  const finished = busy ? null : finishedLabel(items);
  const over = items.length > TODO_MAX;
  const active = (t: TodoItem) => (t.status === "in_progress" ? 0 : t.status === "awaiting_user" ? 1 : 2);
  const keep = over && !expanded ? pick(items, TODO_MAX - 1, active) : new Set(items);
  const more = expanded && (over || finished) ? -1 : over ? items.length - keep.size : 0;
  const x = card.w + LANE_X_GAP;
  const row = TODO_H + TODO_GAP;
  const add = (data: TodoNode["data"]) => {
    const i = out.kids.length;
    const first = i < TODO_MAX;
    out.kids.push({
      block: first ? "todos" : TODOS_MORE,
      dy: (first ? i : i - TODO_MAX) * row,
      node: { id: `todo:${host}:${sessionId}:${data.branch}`, type: "todo", parentId: sessionNodeId(host, sessionId), position: { x: 0, y: 0 }, zIndex: 1, data },
    });
  };
  // 分叉键用正文 + 第几次出现：同一会话里两条一样的 TODO 也各是各的（拖、关互不牵连）。
  const seen = new Map<string, number>();
  if (finished && !expanded)
    add({ host, sessionId, branch: "todo:done", sig: `${finished}#${items.length}`, text: finished, status: "completed", more: items.length, finished: true, dimmed });
  for (const t of finished && !expanded ? [] : items) {
    const n = (seen.get(t.text) ?? 0) + 1;
    seen.set(t.text, n);
    if (!keep.has(t)) continue;
    add({ host, sessionId, branch: n === 1 ? `todo:${t.text}` : `todo:${t.text}#${n}`, sig: t.status, text: t.text, status: t.status, more: 0, dimmed });
  }
  if (more !== 0 && (expanded || !finished)) add({ host, sessionId, branch: more > 0 ? "todo:+" : "todo:collapse", sig: String(more), text: "", status: "pending", more, dimmed });
  out.blocks.push({ id: "todos", rect: { x, y: 0, w: TODO_W, h: TODOS_H } });
  const extra = out.kids.length - TODO_MAX;
  if (extra > 0) out.blocks.push({ id: TODOS_MORE, rect: { x, y: TODOS_H + TODO_GAP, w: TODO_W, h: extra * row - TODO_GAP } });
  return out;
}

/**
 * 应用卡，按第一次用到的先后排：
 * - 小卡（桌面、通用 MCP、折叠起来的小标签）接在 TODO 那一列下面；
 * - 大卡（浏览器、带界面的 App，能操作）在更右边一列。
 * 每张自己一块，再用一次不换地方；多了先留最近用的，收成「+N 个」（占着收起来那张的位置）。
 */
function appForks(
  host: string,
  sessionId: string,
  /** 应用卡（{@link appEntries}，按项目共用的界面已经归给了挂它的那个会话）。 */
  all: AppEntry[],
  dimmed: boolean,
  card: Footprint,
  hasTodos: boolean,
  savedOf: (branch: string) => BranchState[string] | undefined,
  expanded: boolean,
): Forked {
  const out: Forked = { kids: [], blocks: [], held: [] };
  const over = all.length > APP_MAX;
  // 刚在画布上打开、还没调用过的（calls = 0）也算最近的。
  const keep = over && !expanded ? pick(all, APP_MAX - 1, (a) => (a.use.calls === 0 ? -Infinity : -a.use.at)) : new Set(all);
  const more = !over ? 0 : expanded ? -1 : all.length - keep.size;
  const branchOf = (u: AppUse) => `app:${u.kind}:${u.server}`;
  // 浏览器、桌面的画面工位上就有：卡默认收成小标签，要操作再展开。自己摆过、拉过大小的照旧开着。
  const isFolded = (a: AppEntry) => {
    const saved = savedOf(branchOf(a.use));
    return saved?.folded ?? (a.use.kind !== "mcp" && saved?.x === undefined && saved?.w === undefined);
  };
  const isBig = (a: AppEntry) => !isFolded(a) && (a.use.kind === "browser" || !!a.panel);
  const node = (a: AppEntry | null): AppNode => {
    const use = a?.use ?? null;
    const branch = use ? branchOf(use) : more < 0 ? "app:collapse" : "app:+";
    const big = !!a && isBig(a);
    return {
      id: `app:${host}:${sessionId}:${branch}`,
      type: "app",
      parentId: sessionNodeId(host, sessionId),
      position: { x: 0, y: 0 },
      zIndex: big ? 2 : 1,
      // 浏览器 / App 界面里面要留给操作：只认头上那条拖手。
      ...(big ? { dragHandle: ".sw-drag" } : {}),
      data: {
        host,
        sessionId,
        branch,
        sig: use ? String(use.calls) : String(more),
        use,
        more: use ? 0 : more,
        dimmed,
        panel: a?.panel ?? null,
        folded: !!a && isFolded(a),
        ...(a?.share ? { sharers: a.share.sharers, activeSessionId: a.share.activeSessionId } : {}),
      },
    };
  };
  const laneX = card.w + LANE_X_GAP;
  let laneY = hasTodos ? TODOS_H + APP_GAP : 0;
  let bigY = 0;
  for (const a of all) {
    const n = node(a);
    const branch = n.data.branch;
    const big = isBig(a);
    // 折叠、展开、长出界面都换了大小：各记各的位置，来回切不用重新找。
    const block = `${branch}${isFolded(a) ? "#fold" : big ? (a.panel === CANVAS_PANEL ? "#big-board" : "#big") : ""}`;
    const sz = sizeOf(n);
    const at = isFolded(a) ? undefined : savedOf(branch);
    const rect = { x: big ? laneX + APP_W + LANE_GAP : laneX, y: big ? bigY : laneY, w: at?.w ?? sz.w, h: at?.h ?? sz.h };
    if (big) bigY += rect.h + APP_GAP * 2;
    else laneY += rect.h + APP_GAP;
    out.blocks.push({ id: block, rect });
    if (keep.has(a)) out.kids.push({ node: n, block });
    else out.held.push({ block, branch });
  }
  if (more !== 0) {
    const n = node(null);
    if (!out.held.length) out.blocks.push({ id: n.data.branch, rect: { x: laneX, y: laneY, ...sizeOf(n) } });
    const small = out.held.find((h) => !h.block.includes("#big"));
    out.kids.push({ node: n, block: (small ?? out.held[0])?.block ?? n.data.branch });
  }
  return out;
}

/** 发给子代理的话压成一行（去掉 Markdown 记号和开头的角色标签「[general-purpose]」：节点上已经写了角色）。 */
const oneLine = (text: string) =>
  text
    .replace(/^\s*\[[^\]\n]{1,40}\]\s*/, "")
    .replace(/[`*_#>]+/g, "")
    .replace(/\s+/g, " ")
    .trim();

/**
 * 手绘箭头：会话 → 子代理 / TODO / 应用卡（都是分叉，用它们的状态色 / 应用色）；父会话 → 从它分出来的会话
 * （虚线，线上写怎么分的）。来源线只连同一台主机上、两头都在画布上的。
 */
function buildEdges(nodes: AnyNode[]): RoughEdgeType[] {
  const out: RoughEdgeType[] = [];
  const sessions = new Map<string, SessionNode>();
  const branchGroups = new Map<string, number>();
  const branchTotals = new Map<string, number>();
  for (const n of nodes) {
    if (n.type === "session") sessions.set(n.id, n);
    else if (n.type === "agent" || n.type === "app" || n.type === "todo") {
      const gk = `${n.parentId}:${n.type}`;
      branchTotals.set(gk, (branchTotals.get(gk) ?? 0) + 1);
    }
  }
  const fanOf = (parentId: string, kind: string) => {
    const gk = `${parentId}:${kind}`;
    const idx = branchGroups.get(gk) ?? 0;
    branchGroups.set(gk, idx + 1);
    const total = branchTotals.get(gk) ?? 1;
    return total > 1 ? idx - (total - 1) / 2 : 0;
  };

  for (const n of nodes) {
    if (n.type === "agent") {
      out.push({
        id: `e:${n.id}`,
        type: "rough",
        source: n.parentId!,
        sourceHandle: "agents",
        target: n.id,
        targetHandle: "in",
        selectable: false,
        // 子代理：虚线牵着（和分出去的会话一样是「人」，不是工具）；线上写最近一条发给它的话（笔写出来）。
        data: {
          color: n.data.agentId ? agentColor(n.data.status) : ex("#ced4da"),
          width: 1.2,
          dashed: true,
          active: n.data.status === "running",
          fan: fanOf(n.parentId!, "agent"),
          ...(n.data.agentId && (n.data.message || n.data.description)
            ? { say: { text: oneLine(n.data.message || n.data.description) } }
            : {}),
        },
      });
    } else if (n.type === "app") {
      out.push({
        id: `e:${n.id}`,
        type: "rough",
        source: n.parentId!,
        sourceHandle: "apps",
        target: n.id,
        targetHandle: "in",
        selectable: false,
        data: {
          color: n.data.use ? appColor(n.data.use.kind) : ex("#ced4da"),
          width: 1.2,
          active: !!n.data.use?.running,
          fan: fanOf(n.parentId!, "app"),
          // 线中间一颗折叠钮（「+N 个」那张没有）。
          ...(n.data.use ? { fold: { host: n.data.host, sessionId: n.data.sessionId, branch: n.data.branch, folded: n.data.folded } } : {}),
        },
      });
      // 同项目共用这张界面的别的会话：各连一条线（正在调的那条亮起）。
      for (const sh of n.data.sharers ?? []) {
        if (!sessions.has(sh.nodeId)) continue;
        out.push({
          id: `e:${n.id}:${sh.nodeId}`,
          type: "rough",
          source: sh.nodeId,
          sourceHandle: "apps",
          target: n.id,
          targetHandle: "in",
          selectable: false,
          data: { color: appColor("mcp"), width: 1.2, active: sh.running },
        });
      }
    } else if (n.type === "todo") {
      out.push({
        id: `e:${n.id}`,
        type: "rough",
        source: n.parentId!,
        sourceHandle: "todos",
        target: n.id,
        targetHandle: "in",
        selectable: false,
        data: {
          color: n.data.more ? ex("#ced4da") : todoColor(n.data.status),
          width: 1.2,
          active: n.data.status === "in_progress",
          fan: fanOf(n.parentId!, "todo"),
        },
      });
    }
  }
  for (const s of sessions.values()) {
    const host = s.data.host;
    const sum = gatewayStore(host)?.getApp().sessions.find((x) => x.id === s.data.sessionId);
    const l = sum?.lineage;
    if (!l) continue;
    const parent = sessionNodeId(host, l.parent);
    if (!sessions.has(parent)) continue;
    out.push({
      id: `lineage:${host}:${s.data.sessionId}`,
      type: "rough",
      source: parent,
      sourceHandle: "out",
      target: s.id,
      targetHandle: "in",
      selectable: false,
      data: { color: ex("#868e96"), dashed: true, width: 1.4, label: lineageLabel(l), jump: { host, sessionId: l.parent } },
    });
  }
  return out;
}

// ---- 零件 ----

function HudChip({
  mention,
  color,
  title,
  status,
  onOpen,
  onClear,
}: {
  mention: string;
  color: string;
  title: string;
  status: CardStatus;
  onOpen: () => void;
  onClear: () => void;
}) {
  return (
    <div className="enter-fade mx-7 -mb-1 flex items-center gap-2 self-start rounded-t-[12px] border border-b-0 border-[#d0bfff] bg-[#f3f0ff] px-3 pb-2 pt-1.5 text-[13px]">
      <span className="size-2 rounded-full" style={{ background: statusColor(status) }} />
      <span className="text-ink-3">发给</span>
      <span className="sw-hand text-[15px] leading-none" style={{ color }}>
        {mention}
      </span>
      <span className="max-w-[300px] truncate font-medium text-ink-2">{title}</span>
      <span className="text-ink-4">· {TONES[status].label}</span>
      <button type="button" onClick={onOpen} className="motion-colors rounded px-1.5 text-[#6965db] hover:bg-[#e0dfff]">
        打开 1D
      </button>
      <button type="button" title="取消目标（Esc）" onClick={onClear} className="motion-colors flex size-5 items-center justify-center rounded text-ink-4 hover:bg-hover hover:text-ink">
        <X size={12} />
      </button>
    </div>
  );
}

/** 欢迎页的三位：一个朝你招手，一个坐着喝茶，一个小机器人；鼠标过去都会打招呼。 */
const greeter = (role: Person["role"], look: Person["look"], id: number, kind: Doing["kind"], x: number, h: number) => ({ person: { role, look, id }, doing: { kind, text: "", said: 0, since: null, at: null } satisfies Doing, x, h });
const GREETERS = [greeter("dev", {}, 11, "rest", 74, 108), greeter("host", {}, 3, "greet", 184, 108), greeter("robot", { size: 0.76 }, 23, "idle", 282, 108)];

/** 空画布：Excalidraw 欢迎页那样，手写字 + 几个小人，指着下面的输入框。 */
function EmptyHint() {
  return (
    <div className="pointer-events-none absolute inset-0 z-[1] flex items-center justify-center pb-24">
      <div className="flex flex-col items-center gap-3 text-center">
        <div className="relative" style={{ width: 360, height: 132 }}>
          {GREETERS.map((g) => (
            <Actor key={g.x} person={g.person} doing={g.doing} height={g.h} left={g.x} top={126} drawKey={`hello:${g.x}`} hover />
          ))}
        </div>
        <div className="sw-hand text-[34px] leading-none text-[#b5b5c0]">Spatial Workspace</div>
        <div className="text-[13.5px] text-[#a5a5b0]">每个会话是一个小人，标着它在哪台 Dock 上（@本机:s1、@vps:s2）</div>
        <div className="text-[14px] text-[#a5a5b0]">单击选中并向它发话 · 双击打开完整对话 · ⇧ 拖拉框选多卡 · F / T 加分区与便签</div>
      </div>
    </div>
  );
}

/**
 * 1D 聊天：直接画在画布上——别的卡片淡出（sw-focus），点阵底子还在，对话铺在中间一列，没有窗口框。
 * 字号固定（不跟画布缩放）。从被点的卡片位置放大出来，收回时缩回那张卡片；Esc / 「回到 2D」收回。
 */
function OneD({
  from,
  mention,
  color,
  title,
  status,
  agent,
  split,
  onToggleSplit,
  panels,
  onPanels,
  narrow,
  onLeave,
  onClose,
  closeRef,
  children,
}: {
  from: DOMRect | null;
  mention: string;
  color: string;
  title: string;
  status: CardStatus;
  agent: string | null;
  split: boolean;
  onToggleSplit: () => void;
  /** 收起来的右侧面板有几页（0 = 没有）：头上给个钮叫回来。 */
  panels: number;
  onPanels: () => void;
  /** 右侧面板开着：模式开关挪过去了，头栏右边少让一点。 */
  narrow: boolean;
  onLeave: () => void;
  onClose: () => void;
  closeRef: { current: (() => void) | null };
  children: (close: () => void, showing: Showing, onShow: (next: Showing) => void) => ReactNode;
}) {
  // 换成动画看（theater/）。每次打开都先是对话；子代理页没有动画。
  const [showing, setShowing] = useState<Showing>(null);
  const body = useRef<HTMLDivElement>(null);
  const head = useRef<HTMLDivElement>(null);
  const closing = useRef(false);
  const play = useCallback(
    (reverse: boolean) => {
      const el = body.current;
      if (!el) return null;
      const dir = reverse ? "reverse" : "normal";
      head.current?.animate([{ opacity: 0, transform: "translateY(-6px)" }, { opacity: 1, transform: "none" }], { duration: 260, easing: "ease-out", direction: dir, fill: "both" });
      const box = el.getBoundingClientRect();
      const parent = el.offsetParent?.getBoundingClientRect();
      // 从卡片中心长出来：变换原点放在卡片中心（换算到这一层的坐标），缩放比按卡片宽度。
      if (from && parent && box.width > 0) {
        const ox = from.x + from.width / 2 - (box.x - parent.x);
        const oy = from.y + from.height / 2 - (box.y - parent.y);
        const k = Math.max(0.2, Math.min(1, from.width / box.width));
        el.style.transformOrigin = `${ox}px ${oy}px`;
        return el.animate([{ transform: `scale(${k})`, opacity: 0 }, { transform: "none", opacity: 1 }], {
          duration: reverse ? 280 : 360,
          easing: "cubic-bezier(0.2, 0, 0, 1)",
          direction: dir,
          fill: "both",
        });
      }
      return el.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 200, easing: "ease-out", direction: dir, fill: "both" });
    },
    [from],
  );
  useLayoutEffect(() => {
    play(false);
  }, [play]);
  const close = useCallback(() => {
    if (closing.current) return;
    closing.current = true;
    onLeave();
    const a = play(true);
    if (a) a.onfinish = onClose;
    else onClose();
  }, [play, onLeave, onClose]);
  useEffect(() => {
    closeRef.current = close;
    return () => {
      if (closeRef.current === close) closeRef.current = null;
    };
  }, [close, closeRef]);
  return (
    <div
      className={`sw-1d ${
        split
          ? "sw-1d-split pointer-events-auto absolute inset-y-0 left-0 z-20 flex w-[50%] min-w-[420px] max-w-[640px] flex-col border-r border-[#1e1e1e1a]"
          : "absolute inset-0 z-20 flex min-h-0 flex-col"
      }`}
    >
      {/* 头：回到 2D、短名、标题、状态、并排画布——手写在画布上，不是窗口标题栏 */}
      <div
        ref={head}
        className={`@container/head flex h-[52px] shrink-0 items-center gap-2.5 pl-[92px] pt-1 ${split ? "pr-3" : narrow ? "pr-[52px]" : "pr-[200px]"}`}
        data-tauri-drag-region
      >
        <button
          type="button"
          title={showing ? "回到 2D" : "回到 2D（Esc）"}
          onClick={close}
          className="sw-island motion-colors flex h-8 shrink-0 items-center gap-1.5 rounded-[8px] bg-white px-2.5 text-[13.5px] text-ink-2 hover:text-[#6965db]"
        >
          <ArrowLeft size={14} />
          2D
          {!showing && <kbd className="rounded border border-[#dee2e6] px-1 font-mono text-[11px] text-ink-4">Esc</kbd>}
        </button>
        <span className="sw-hand shrink-0 text-[22px] leading-none" style={{ color }}>
          {mention}
        </span>
        <span className="min-w-0 flex-1 truncate text-[17px] font-semibold text-ink">{title}</span>
        {agent && <span className="shrink-0 text-[13.5px] text-ink-4">· 子代理</span>}
        <StatusPill status={status} />
        {!agent && (
          <button
            type="button"
            data-sw-theater
            aria-pressed={!!showing}
            title={showing ? "回到对话（Esc）" : "用动画看它在干什么：在跑的看现场，跑完的看回放"}
            onClick={() => setShowing(showing ? null : { turnId: null })}
            className={`sw-island motion-colors flex h-8 shrink-0 items-center gap-1 rounded-[8px] px-2 text-[13px] ${
              showing ? "bg-[#e0dfff] font-medium text-[#030064]" : "bg-white text-ink-3 hover:text-[#6965db]"
            }`}
          >
            <Clapperboard size={13} />
            <span className="@max-[640px]/head:hidden">动画</span>
            {showing && <kbd className="rounded border border-[#6965db55] px-1 font-mono text-[11px]">Esc</kbd>}
          </button>
        )}
        <button
          type="button"
          title={split ? "恢复全屏 1D 对话" : "并排画布：左侧对话，右侧保持画布浏览器/白板可操作"}
          onClick={onToggleSplit}
          className={`sw-island motion-colors flex h-8 shrink-0 items-center gap-1 rounded-[8px] px-2 text-[13px] ${
            split ? "bg-[#e0dfff] font-medium text-[#030064]" : "bg-white text-ink-3 hover:text-[#6965db]"
          }`}
        >
          <Columns2 size={13} />
          <span className="@max-[640px]/head:hidden">并排画布</span>
        </button>
        {panels > 0 && (
          <button
            type="button"
            data-sw-side-toggle
            title="展开刚才收起的侧边面板"
            onClick={onPanels}
            className="sw-island enter-fade motion-colors flex h-8 shrink-0 items-center gap-1 rounded-[8px] bg-white px-2 text-[13px] text-ink-3 hover:text-[#6965db]"
          >
            <PanelRight size={13} />
            <span className="@max-[640px]/head:hidden">面板</span>
            {panels > 1 && <span className="tabular-nums text-ink-4">{panels}</span>}
          </button>
        )}
      </div>
      <div ref={body} className="sw-1d-body relative flex min-h-0 flex-1 flex-col">
        {children(close, showing, setShowing)}
      </div>
    </div>
  );
}
