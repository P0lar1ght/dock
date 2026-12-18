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
import { ArrowLeft, Columns2, MessageSquare, X } from "lucide-react";
import type { SessionSummary } from "../../model";
import type { TodoStatus } from "../../components/tools/specs";
import { focusGateway, GatewayScope, gatewayStore, openGateway, store, useGatewayId } from "../../dock/store";
import { usePrefs } from "../../dock/prefs";
import { SubagentPage } from "../../components/SubagentPage";
import {
  ComposerMentionsContext,
  setWorkspacePanelHandler,
  toolPanelFor,
  useToolPanelVersion,
  type ComposerMentions,
  type MentionItem,
  type WorkspaceModeProps,
} from "../registry";
import { statusOf, useAgents, useHosts, visibleSessions, type AgentChip, type CardStatus, type Host } from "./hosts";
import {
  AGENT_GAP,
  AGENT_MAX,
  AGENT_W,
  CARD_H,
  CARD_W,
  cardKey,
  cardSize,
  TODO_GAP,
  AGENT_H,
  APP_GAP,
  APP_H,
  APP_MAX,
  APP_W,
  BROWSER_H,
  BROWSER_W,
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
  loadZones,
  saveBranches,
  saveHudCollapsed,
  saveMinimap,
  saveNotes,
  saveOpened,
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
  resolveCollisions,
  tidySelection,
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
  placeCards,
  saveHidden,
  saveLayout,
  saveMembers,
  type Footprint,
  type Hidden,
  type Layout,
  type Members,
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
import { RoughEdge, type RoughEdgeType } from "./edges";
import { roughLine, seedOf } from "./rough";
import { NoteCard, ZoneCard, type NoteNode, type ZoneNode } from "./annotations";
import { ex } from "./theme";
import { withAlpha } from "../../dock/colors";
import { ComposerFrames } from "./frames";
import { lineageLabel, originOf } from "./origin";
import { roleFigure } from "./figure";
import { PenLayer } from "./pen";
import { ModeSwitch } from "../../components/ModeSwitch";
import { StampIcon } from "./stamps";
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
const NO_FORKS: Forks = { todos: new Map(), apps: new Map() };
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
  const commit = useCallback((next: (s: Snapshot) => Snapshot, undoable = true) => {
    setSnap((cur) => {
      const n = next(cur);
      if (n === cur) return cur;
      if (undoable) {
        setPast((p) => [...p.slice(-49), cur]);
        setFuture([]);
      }
      if (n.layout !== cur.layout) saveLayout(n.layout);
      if (n.members !== cur.members) saveMembers(n.members);
      if (n.hidden !== cur.hidden) saveHidden(n.hidden);
      if (n.branches !== cur.branches) saveBranches(n.branches);
      if (n.zones !== cur.zones) saveZones(n.zones);
      if (n.notes !== cur.notes) saveNotes(n.notes);
      return n;
    });
  }, []);
  const restore = useCallback((to: Snapshot) => {
    saveLayout(to.layout);
    saveMembers(to.members);
    saveHidden(to.hidden);
    saveBranches(to.branches);
    saveZones(to.zones);
    saveNotes(to.notes);
    setSnap(to);
  }, []);
  const undo = useCallback(() => {
    if (!past.length) return;
    setFuture((f) => [snap, ...f]);
    setPast((p) => p.slice(0, -1));
    restore(past[past.length - 1]);
  }, [past, snap, restore]);
  const redo = useCallback(() => {
    if (!future.length) return;
    setPast((p) => [...p, snap]);
    setFuture((f) => f.slice(1));
    restore(future[0]);
  }, [future, snap, restore]);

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
  // 缩远了卡片只剩字：TODO 和子代理两个分叉先收起来，画面只留会话和来源箭头。
  const far = useViewportStore((v) => v.transform[2] < FAR_ZOOM);
  const built = useMemo(
    () =>
      buildNodes(
        groups,
        snap.layout,
        target,
        far ? new Map() : agents,
        far ? NO_FORKS : forks,
        filter,
        snap.branches,
        opened,
        snap.zones,
        snap.notes,
        autoEditZone,
        autoEditNote,
        expandedForks,
        returningKeys,
        snap.members,
      ),
    // panelVersion：MCP App 的工具表到了 / 变了，哪些调用有界面跟着变。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [groups, snap.layout, target, agents, forks, filter, far, snap.branches, opened, panelVersion, snap.zones, snap.notes, autoEditZone, autoEditNote, expandedForks, returningKeys, snap.members],
  );
  const desired = built.nodes;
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

  // ---- 用户展开分叉弹出大卡导致 footprint 变大时：自动轻推重叠的邻居避让 ----
  // 只认刚被用户展开的那几张（nudgeKeys）：缩远再拉近、启动后分叉数据陆续到，footprint 也会变大，
  // 那时候替用户挪卡、还写进存盘的摆放（撤销不回来）就是乱动了。
  const prevFootprints = useRef<Map<string, Footprint>>(new Map());
  const nudgeKeys = useRef<Set<string>>(new Set());
  useEffect(() => {
    const prev = prevFootprints.current;
    prevFootprints.current = built.footprints;
    if (!nudgeKeys.current.size) return;
    const expanded: string[] = [];
    for (const k of nudgeKeys.current) {
      const fp = built.footprints.get(k);
      const old = prev.get(k);
      if (fp && old && (fp.w > old.w + 40 || fp.h > old.h + 40)) expanded.push(k);
    }
    nudgeKeys.current.clear();
    if (!expanded.length) return;
    const allKeys = built.allKeys;
    commit((cur) => {
      let nextLayout = cur.layout;
      for (const anchor of expanded) nextLayout = resolveCollisions(allKeys, nextLayout, (k) => built.footprints.get(k) ?? cardSize(nextLayout, k), anchor);
      return nextLayout === cur.layout ? cur : { ...cur, layout: nextLayout };
    }, false);
  }, [built.footprints, built.allKeys, commit]);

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
            layout[k] = { ...layout[k], x: Math.round(n.position.x), y: Math.round(n.position.y) };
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
  const fitAll = useCallback((duration = 280) => void flow.fitView({ ...FIT, duration }), [flow]);
  // 自己没动过视口之前，卡片数一变就重新铺全景（刚连上时会话列表还没到）。
  // 用户拖过 / 缩放过（带事件的 move）就不再替他挪。视口没就绪（onInit 之前）调了也不生效。
  const initialized = useNodesInitialized();
  const [viewportReady, setViewportReady] = useState(false);
  const userMoved = useRef(false);
  const fittedCount = useRef(-1);
  const cardCount = nodes.filter((n) => n.type === "session").length;
  useEffect(() => {
    if (!viewportReady || !initialized || userMoved.current || cardCount === fittedCount.current) return;
    const t = window.setTimeout(() => {
      const first = fittedCount.current === -1;
      fittedCount.current = cardCount;
      fitAll(first ? 0 : 280);
    }, 50);
    return () => window.clearTimeout(t);
  }, [viewportReady, initialized, cardCount, fitAll]);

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
  const doOpen = useCallback((host: string, id: string, agentId: string | null = null) => {
    gatewayStore(host)?.select(id);
    setTarget({ host, id });
    const el = containerRef.current?.querySelector<HTMLElement>(`.react-flow__node[data-id="${CSS.escape(sessionNodeId(host, id))}"]`);
    const box = containerRef.current?.getBoundingClientRect();
    const r = el?.getBoundingClientRect();
    setZoomed({ host, id, agentId, from: r && box ? new DOMRect(r.x - box.x, r.y - box.y, r.width, r.height) : null });
  }, []);
  const focusNewChat = useCallback((host: string) => {
    setTarget(null);
    setHudCollapsed(false);
    focusHost(host);
    // 新对话输入框要等 Dock 开出会话才挂上（换主机还会整个重挂）：出现了再聚焦，最多等 2 秒。
    const until = Date.now() + 2000;
    const tryFocus = () => {
      const ta = hudRef.current?.querySelector<HTMLTextAreaElement>("textarea");
      if (ta && !ta.closest("[data-session-input]")) ta.focus();
      else if (Date.now() < until) window.setTimeout(tryFocus, 50);
    };
    window.setTimeout(tryFocus, 0);
  }, []);

  // 要开 MCP App 面板时（工具卡「在面板打开」、Agent 调白板时跟过去）：界面改开在画布上，
  // 挂在正在看的会话（1D 里的 / 输入框目标，都没有就用经典界面那边的）下面；别的面板照旧交给经典界面。
  const focusRef = useRef<{ host: string; id: string } | null>(null);
  focusRef.current = zoomed ? { host: zoomed.host, id: zoomed.id } : target;

  // 离开 Spatial（切回经典、或会话里要开经典的侧边面板）：经典界面只认前台网关，先把它切到
  // 正在看的那个会话（1D 里的 / 输入框目标）所在的主机，再让经典界面打开那个会话，面板和会话区才对得上。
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
  useEffect(
    () =>
      setWorkspacePanelHandler((kind) => {
        if (!kind.startsWith("mcp-app:")) return false;
        // 挂到哪个会话：正在看的；没有就找画布上用过这个服务的会话；再没有就最近有动静的那个。
        const server0 = decodeURIComponent(kind.split(":")[1] ?? "");
        const at = focusRef.current ?? sessionForServer.current(server0);
        if (!at) return false;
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
        return true;
      }),
    [],
  );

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

  // 保持 latest built / nodes 引用，避免 actions 因流式更新频繁换引用导致子节点重渲染。
  const builtRef = useRef(built);
  builtRef.current = built;
  const nodesRef = useRef(nodes);
  nodesRef.current = nodes;

  // ---- 视图居中 & 「等你处理」跳转 ----
  const focusSession = useCallback(
    (host: string, id: string) => {
      doTarget(host, id);
      void flow.fitView({ nodes: [{ id: sessionNodeId(host, id) }], padding: 0.45, maxZoom: 1, duration: 320 });
    },
    [doTarget, flow],
  );
  const waitingCursor = useRef(0);
  const focusNextWaiting = useCallback(() => {
    const waiting = builtRef.current.nodes.filter((n): n is SessionNode => n.type === "session" && n.data.status === "waiting");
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
      const parentPos = cur.layout[parentKey] ?? builtRef.current.positions.get(parentKey);
      const hidden = { ...cur.hidden };
      delete hidden[newKey];
      const layout = parentPos
        ? { ...cur.layout, [newKey]: { x: Math.round((parentPos.x ?? 0) + CARD_W + 120), y: Math.round(parentPos.y ?? 0) } }
        : cur.layout;
      return { ...cur, members: { ...cur.members, [newKey]: Date.now() }, hidden, layout };
    });
    window.setTimeout(() => focusSession(pf.host, created.id), 90);
  }, [hosts, commit, focusSession]);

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
      else {
        nextSet.add(key);
        nudgeKeys.current.add(key);
      }
      return { ...cur, [kind]: nextSet };
    });
  }, []);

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
      const k = cardKey(s.data.host, s.data.sessionId);
      const fp = builtRef.current.footprints.get(k) ?? { w: s.width ?? CARD_W, h: s.height ?? CARD_H };
      minX = Math.min(minX, s.position.x);
      minY = Math.min(minY, s.position.y);
      maxX = Math.max(maxX, s.position.x + fp.w);
      maxY = Math.max(maxY, s.position.y + fp.h);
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
            if (v.folded || v.w !== undefined || v.h !== undefined) {
              branches[k] = { ...(v.folded ? { folded: true } : {}), ...(v.w !== undefined ? { w: v.w } : {}), ...(v.h !== undefined ? { h: v.h } : {}) };
            }
          }
          return changed ? { ...cur, branches } : cur;
        });
      },
      focusSession,
      openAgent: (host, id, agentId) => doOpen(host, id, agentId),
      resizeCard: (host, id, box) =>
        commit((cur) => {
          const k = cardKey(host, id);
          const next = { x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
          const updatedLayout = { ...cur.layout, [k]: next };
          const pushed = resolveCollisions(
            builtRef.current.allKeys,
            updatedLayout,
            (key) => {
              const fp = builtRef.current.footprints.get(key);
              if (key === k) return { w: Math.max(next.w, fp?.w ?? next.w), h: Math.max(next.h, fp?.h ?? next.h) };
              return fp ?? cardSize(updatedLayout, key);
            },
            k,
          );
          return { ...cur, layout: pushed };
        }),
      resizeBranch: (host, id, branch, box) =>
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          const next = { ...cur.branches[k], x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
          return { ...cur, branches: { ...cur.branches, [k]: next } };
        }),
      foldBranch: (host, id, branch, fold) =>
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          const { folded: _was, ...rest } = cur.branches[k] ?? {};
          return { ...cur, branches: { ...cur.branches, [k]: fold ? { ...rest, folded: true } : rest } };
        }),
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
          const nextLayout = tidySelection(insideKeys, builtRef.current.allKeys, cur.layout, (k) => builtRef.current.footprints.get(k) ?? cardSize(cur.layout, k));
          // 同时顺便把框扩到刚好包住整理后的会话。
          let minX = z.x;
          let minY = z.y;
          let maxX = z.x + z.w;
          let maxY = z.y + z.h;
          for (const k of insideKeys) {
            const p = nextLayout[k];
            const fp = builtRef.current.footprints.get(k) ?? cardSize(nextLayout, k);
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
    [doTarget, doOpen, commit, focusSession, snap.zones, insertMention, insertNoteText, toggleExpandFork, startWire],
  );

  // 点击层级：单击设输入目标，双击打开 1D；⇧+点击交给 React Flow 多选。
  const onNodeClick: NodeMouseHandler<AnyNode> = useCallback(
    (e, node) => {
      if (panning || node.type !== "session") return;
      if (e.shiftKey) return;
      doTarget(node.data.host, node.data.sessionId);
    },
    [panning, doTarget],
  );
  const onNodeDoubleClick: NodeMouseHandler<AnyNode> = useCallback(
    (e, node) => {
      if (panning || node.type !== "session") return;
      // 连点卡片上的按钮（停止、分叉、展开…）是在点按钮，不是要进 1D。
      if (e.target instanceof Element && e.target.closest("button, a, input, textarea, select, [role='button']")) return;
      doOpen(node.data.host, node.data.sessionId);
    },
    [panning, doOpen],
  );

  const tidy = useCallback(() => {
    const selKeys = selectedSessions.map((n) => cardKey(n.data.host, n.data.sessionId));
    if (selKeys.length >= 2) {
      const selPrefixes = selKeys.map((k) => `${k}\n`);
      commit((cur) => {
        const nextLayout = tidySelection(selKeys, builtRef.current.allKeys, cur.layout, (k) => builtRef.current.footprints.get(k) ?? cardSize(cur.layout, k));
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
        layout: Object.fromEntries(
          Object.entries(cur.layout)
            .filter(([, v]) => v.w !== undefined || v.h !== undefined)
            .map(([k, v]) => [k, { w: v.w, h: v.h }]),
        ),
        branches,
      };
    });
    window.setTimeout(() => fitAll(), 60);
  }, [selectedSessions, commit, fitAll]);

  // ---- 快捷键（Excalidraw 那一套） ----
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const typing = editing(e.target);
      if (e.key === "Escape") {
        if (searchOpen || help || picker || wireMenu) {
          setSearchOpen(false);
          setHelp(false);
          setPicker(false);
          setWireMenu(null);
        } else if (tool === "zone" || tool === "note") {
          setTool("select");
          setDrawBox(null);
        } else if (zoomed) closeZoom.current?.();
        else if (!typing) {
          if (target) setTarget(null);
          clearSelection();
        }
        return;
      }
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
      // 1D 视图开着时画布的快捷键都不管（那是对话的地盘）。
      if (typing || zoomed) return;
      if (mod && (e.key === "=" || e.key === "+")) {
        e.preventDefault();
        void flow.zoomIn({ duration: 160 });
      } else if (mod && e.key === "-") {
        e.preventDefault();
        void flow.zoomOut({ duration: 160 });
      } else if (mod && e.key === "0") {
        e.preventDefault();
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
        fitAll();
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
      if (e.key === " ") setSpaceHeld(false);
    };
    const onBlur = () => setSpaceHeld(false);
    window.addEventListener("keydown", onKey);
    window.addEventListener("keyup", onUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("keyup", onUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [zoomed, target, help, picker, searchOpen, wireMenu, tool, flow, undo, redo, fitAll, focusNewChat, clearSelection, commit, focusNextWaiting]);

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
        <div data-session-input className="flex min-h-0 flex-col">
          <GatewayScope host={target.host}>{renderSessionInput(targetSession)}</GatewayScope>
        </div>
      </>
    );
  } else {
    hud = renderNewChat((id) => {
      addMember(fg, id, false);
      doTarget(fg, id);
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

  return (
    <ActionsContext.Provider value={actions}>
      <div
        ref={(el) => {
          containerRef.current = el;
          setFlowEl(el);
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
          onMoveStart={(e) => {
            if (e) userMoved.current = true;
          }}
          onNodeDragStart={onNodeDragStart}
          onNodeDrag={onNodeDrag}
          onNodeDragStop={onNodeDragStop}
          onNodeClick={onNodeClick}
          onNodeDoubleClick={onNodeDoubleClick}
          onPaneClick={() => {
            setPicker(false);
            setHelp(false);
            if (target) setTarget(null);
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
          <ModeSwitch mode="spatial" from="" onPick={(id) => id === "" && openClassic(null)} />
          <HelpButton open={help} onToggle={() => setHelp((h) => !h)} />
        </div>

        {/* 顶部居中：工具栏（窄窗口挪到标题下面一行） */}
        <div data-sw-chrome className="pointer-events-none absolute inset-x-0 top-[10px] z-10 flex justify-center max-[1120px]:top-[78px]">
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
            />
            {picker && (
              <div className="absolute left-1/2 top-12 -translate-x-1/2">
                <SessionPicker
                  hosts={hosts}
                  onCanvas={onCanvas}
                  onPick={(host, s) => {
                    addMember(host, s.id);
                    setPicker(false);
                    userMoved.current = false;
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
        />

        {/* 视野外有「等你处理」的会话：屏幕边缘指示胶囊，点一下直接飞过去 */}
        <OffscreenWaitings nodes={nodes} containerRef={containerRef} onJump={focusSession} />

        {/* 左下：缩放 + 撤销 */}
        <div data-sw-chrome className="pointer-events-none absolute bottom-4 left-4 z-10 flex gap-2">
          <ZoomIsland onFit={() => fitAll()} />
          <HistoryIsland canUndo={past.length > 0} canRedo={future.length > 0} onUndo={undo} onRedo={redo} />
        </div>

        {empty && <EmptyHint />}

        {/* 底部固定的输入框：画布怎么缩放都 1:1 待在这。支持 ⌘. 收起为极简胶囊纯观战。 */}
        {hud && !hudCollapsed && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex justify-center px-6 pb-1">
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
              className="sw-island enter-fade pointer-events-auto flex h-9 items-center gap-2 rounded-full bg-white px-4 text-[12.5px] text-ink-2 hover:bg-[#f1f0ff] hover:text-[#4a47b1]"
            >
              <MessageSquare size={14} className="text-[#6965db]" />
              <span>{target && targetSession ? `发给 ${mention(target.host, targetHost?.name ?? target.host, target.id)}` : "展开输入框"}</span>
              <kbd className="rounded border border-[#dee2e6] px-1 font-mono text-[10px] text-ink-4">⌘.</kbd>
            </button>
          </div>
        )}

        {/* 空间快速搜索（⌘K） */}
        {searchOpen && (
          <SpaceSearch
            entries={searchEntries}
            onPick={(it) => {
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
            {(close) => (
              <GatewayScope host={zoomed.host}>
                {zoomed.agentId ? (
                  <SubagentPage session={zoomedSession} agentId={zoomed.agentId} onBack={() => setZoomed({ ...zoomed, agentId: null, from: null })} windowControls={null} />
                ) : (
                  <ComposerMentionsContext.Provider value={composerMentions}>{renderSession(zoomedSession, close)}</ComposerMentionsContext.Provider>
                )}
              </GatewayScope>
            )}
          </OneD>
        )}
      </div>
    </ActionsContext.Provider>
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
    if (n.data.panel) return { w: EMBED_W, h: EMBED_H };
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

function buildNodes(
  groups: Group[],
  layout: Layout,
  target: { host: string; id: string } | null,
  agents: Map<string, AgentChip[]>,
  forks: Forks,
  filter: Filter,
  saved: BranchState,
  opened: Record<string, string[]>,
  zones: ZoneItem[],
  notes: NoteItem[],
  autoEditZone: string | null,
  autoEditNote: string | null,
  expandedForks: { todos: Set<string>; agents: Set<string>; apps: Set<string> },
  returningKeys: Set<string>,
  joinedAt: Record<string, number>,
): { nodes: AnyNode[]; footprints: Map<string, Footprint>; positions: Map<string, { x: number; y: number }>; allKeys: string[] } {
  const all = groups.flatMap((g) => g.sessions.map((s) => ({ g, s, key: cardKey(g.host.id, s.id) })));
  const allKeys = all.map((c) => c.key);
  const appsOf = shareAppEntries(
    all.map(({ g, s, key }) => ({ host: g.host.id, id: s.id, key, cwd: s.cwd, entries: appEntries(g.host.id, forks.apps.get(key) ?? [], opened[key] ?? []) })),
    saved,
    joinedAt,
  );
  // 先排好每张会话分叉出去的卡（默认位置），按它们算出这张会话的占地，再摆会话。
  const kidsOf = new Map<string, (TodoNode | AppNode | AgentNode)[]>();
  const footprint = new Map<string, { w: number; h: number }>();
  for (const { g, s, key } of all) {
    const host = g.host.id;
    const status = g.host.app ? statusOf(g.host.app, s.id) : "idle";
    const dimmed = filter !== "all" && status !== filter;
    const card = cardSize(layout, key);
    const isOpen = (n: TodoNode | AppNode | AgentNode) => saved[branchKey(key, n.data.branch)]?.closed !== n.data.sig;
    // 子代理一排在会话下面，可能比会话宽：右边 TODO / 应用那一列从这排的右边缘之后开始，不压上去。
    const agentKids = agentNodes(host, s.id, agents.get(key) ?? [], dimmed, card, expandedForks.agents.has(key)).filter(isOpen);
    const agentsRight = agentKids.reduce((r, n) => Math.max(r, n.position.x + sizeOf(n).w), 0);
    const laneX = Math.max(card.w, agentsRight) + LANE_X_GAP;
    const kids: (TodoNode | AppNode | AgentNode)[] = [
      ...forkNodes(
        host,
        s.id,
        forks.todos.get(key) ?? [],
        appsOf.get(key) ?? [],
        dimmed,
        (b) => !!saved[branchKey(key, b)]?.folded,
        laneX,
        expandedForks.todos.has(key),
        expandedForks.apps.has(key),
      ).filter(isOpen),
      ...agentKids,
    ];
    let w = card.w;
    let h = card.h;
    for (const n of kids) {
      const sz = sizeOf(n);
      w = Math.max(w, n.position.x + sz.w);
      h = Math.max(h, n.position.y + sz.h);
    }
    footprint.set(key, { w, h });
    // 拖过的分叉卡照拖过的位置（不算进占地：默认摆放不跟着它跳）。
    kidsOf.set(
      key,
      kids.map((n) => {
        // 拉过的大小也照拉过的；没拉过用默认大小（卡片里按节点的 width / height 铺）。
        const at = saved[branchKey(key, n.data.branch)];
        const sz = sizeOf(n);
        // 折叠成小标签的不认拉过的大小（展开回来再用）。
        const folded = n.type === "app" && n.data.folded;
        const sized = { ...n, width: folded ? sz.w : (at?.w ?? sz.w), height: folded ? sz.h : (at?.h ?? sz.h) };
        return at && at.x !== undefined && at.y !== undefined ? { ...sized, position: { x: at.x, y: at.y } } : sized;
      }),
    );
  }
  const at = placeCards(
    allKeys,
    layout,
    (k) => footprint.get(k) ?? cardSize(layout, k),
  );
  const out: AnyNode[] = [];
  const savedKeys = Object.keys(saved);
  // 先挂底层分区框（统计落在框内的会话数与状态）。zIndex 压到 -1000：React Flow 选中节点会抬
  // 1000（elevateNodesOnSelect），选中的框也还在卡片（1）下面，框里的卡照样点得到。
  for (const z of zones) {
    let count = 0;
    let running = 0;
    let waiting = 0;
    for (const { g, s, key } of all) {
      const p = at.get(key);
      if (!p) continue;
      const card = cardSize(layout, key);
      if (!insideZone(z, { x: p.x, y: p.y, w: card.w, h: card.h })) continue;
      count++;
      const st = g.host.app ? statusOf(g.host.app, s.id) : "idle";
      if (st === "running") running++;
      else if (st === "waiting") waiting++;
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
  for (const { g, s, key } of all) {
    const host = g.host.id;
    const status = g.host.app ? statusOf(g.host.app, s.id) : "idle";
    const dimmed = filter !== "all" && status !== filter;
    const card = cardSize(layout, key);
    const prefix = `${key}\n`;
    const hasCustomBranches = savedKeys.some((bk) => {
      if (!bk.startsWith(prefix)) return false;
      const v = saved[bk];
      return v && (v.x !== undefined || v.y !== undefined || v.closed !== undefined);
    });
    out.push({
      id: sessionNodeId(host, s.id),
      type: "session",
      position: at.get(key)!,
      // 会话能拉大小（拉大了气泡跟着变大，多露几行）。
      width: card.w,
      height: card.h,
      zIndex: 1,
      data: {
        host,
        sessionId: s.id,
        mention: `@${hostLabel(host, g.host.name)}:${handleOf(host, s.id)}`,
        status,
        title: s.title,
        preset: s.preset,
        presetId: s.presetId,
        home: s.chat ? "" : s.home,
        origin: originOf(s, g.sessions),
        subagents: s.subagentsRunning,
        updatedAt: s.updatedAt,
        targeted: !!target && target.host === host && target.id === s.id,
        dimmed,
        hasCustomBranches,
        returning: returningKeys.has(key),
        role: roleFigure(s.preset, s.presetId, s.lineage),
      },
    });
    out.push(...(kidsOf.get(key) ?? []));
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
  return { nodes: out, footprints: footprint, positions: at, allKeys };
}

/** 会话下面那一排子代理（小孩）：在跑的在前，放不下就留最后一格写「+N」（支持原地展开/收起）。 */
function agentNodes(host: string, sessionId: string, chips: AgentChip[], dimmed: boolean, card: { w: number; h: number }, expanded = false): AgentNode[] {
  if (chips.length === 0) return [];
  const over = chips.length > AGENT_MAX;
  const shown = over && !expanded ? chips.slice(0, AGENT_MAX - 1) : chips;
  const more = over && !expanded ? chips.length - shown.length : over && expanded ? -1 : 0;
  // 一排铺满会话的宽度；放不下就挨着排（至少留 12 的空）。
  const step = Math.max(AGENT_W + 12, AGENT_W + (card.w - AGENT_MAX * AGENT_W) / (AGENT_MAX - 1));
  const parentId = sessionNodeId(host, sessionId);
  const node = (i: number, data: AgentNode["data"]): AgentNode => ({
    id: `agent:${host}:${sessionId}:${data.branch}`,
    type: "agent",
    parentId,
    position: { x: i * step, y: card.h + AGENT_GAP },
    zIndex: 1,
    data,
  });
  const out = shown.map((c, i) =>
    node(i, {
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
    }),
  );
  if (more !== 0)
    out.push(
      node(shown.length, {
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
      }),
    );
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
    else all.unshift({ use: { kind: "mcp", server, calls: 0, running: false, recent: [], url: null, shot: null, at: 0 }, panel: kind });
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
 * 卡片右边分叉出去的东西，排成两列：
 * - 第一列（紧挨卡片）：TODO 从顶上往下排（在做 / 等你的提前，多了收成「+N 项」，支持原地展开），下面接着桌面卡、别的 MCP 卡；
 * - 第二列：浏览器卡（大，能操作）。
 * 应用最近用的在前，多了收成「+N 个」。
 */
function forkNodes(
  host: string,
  sessionId: string,
  items: TodoItem[],
  /** 应用卡（{@link appEntries}，按项目共用的界面已经归给了挂它的那个会话）。 */
  all: AppEntry[],
  dimmed: boolean,
  folded: (branch: string) => boolean,
  /** TODO / 应用那一列的 x（相对会话）：会话右边，或子代理一排的右边。 */
  laneX: number,
  expandTodos = false,
  expandApps = false,
): (TodoNode | AppNode)[] {
  const parentId = sessionNodeId(host, sessionId);
  const out: (TodoNode | AppNode)[] = [];
  let y = 0;
  if (items.length) {
    const rank: Record<TodoStatus, number> = { in_progress: 0, awaiting_user: 1, pending: 2, completed: 3, cancelled: 4 };
    // 原来的顺序是计划顺序：只把在做 / 等你的往前提，其余保持原样。
    const sorted = items.map((t, i) => ({ t, i })).sort((a, b) => Math.min(rank[a.t.status], 2) - Math.min(rank[b.t.status], 2) || a.i - b.i);
    const over = sorted.length > TODO_MAX;
    const shown = over && !expandTodos ? sorted.slice(0, TODO_MAX - 1) : sorted;
    const more = over && !expandTodos ? sorted.length - shown.length : over && expandTodos ? -1 : 0;
    const todo = (data: TodoNode["data"]): TodoNode => {
      const n: TodoNode = { id: `todo:${host}:${sessionId}:${data.branch}`, type: "todo", parentId, position: { x: laneX, y }, zIndex: 1, data };
      y += TODO_H + TODO_GAP;
      return n;
    };
    // 分叉键用正文 + 第几次出现：同一会话里两条一样的 TODO 也各是各的（拖、关互不牵连）。
    const seen = new Map<string, number>();
    for (const { t } of shown) {
      const n = (seen.get(t.text) ?? 0) + 1;
      seen.set(t.text, n);
      const branch = n === 1 ? `todo:${t.text}` : `todo:${t.text}#${n}`;
      out.push(todo({ host, sessionId, branch, sig: t.status, text: t.text, status: t.status, more: 0, dimmed }));
    }
    if (more !== 0) out.push(todo({ host, sessionId, branch: more > 0 ? "todo:+" : "todo:collapse", sig: String(more), text: "", status: "pending", more, dimmed }));
    y += 14;
  }
  const overApps = all.length > APP_MAX;
  const shownApps = overApps && !expandApps ? all.slice(0, APP_MAX - 1) : all;
  const moreApps = overApps && !expandApps ? all.length - shownApps.length : overApps && expandApps ? -1 : 0;
  // 大卡（能操作的：浏览器、带界面的 App）放第二列，小卡（桌面、通用 MCP）和折叠起来的小标签接在 TODO 下面。
  const branchOf = (u: AppUse) => `app:${u.kind}:${u.server}`;
  const isFolded = (a: { use: AppUse }) => folded(branchOf(a.use));
  const isBig = (a: AppEntry) => !isFolded(a) && (a.use.kind === "browser" || !!a.panel);
  const big = shownApps.filter(isBig);
  const lane = shownApps.filter((a) => !isBig(a));
  const app = (a: AppEntry | null, pos: { x: number; y: number }, more = 0): AppNode => {
    const use = a?.use ?? null;
    const branch = use ? branchOf(use) : more < 0 ? "app:collapse" : "app:+";
    const bigCard = !!a && isBig(a);
    return {
      id: `app:${host}:${sessionId}:${branch}`,
      type: "app",
      parentId,
      position: pos,
      zIndex: bigCard ? 2 : 1,
      // 浏览器 / App 界面里面要留给操作：只认头上那条拖手。
      ...(bigCard ? { dragHandle: ".sw-drag" } : {}),
      data: {
        host,
        sessionId,
        branch,
        sig: use ? String(use.calls) : String(more),
        use,
        more,
        dimmed,
        panel: a?.panel ?? null,
        folded: !!a && isFolded(a),
        ...(a?.share ? { sharers: a.share.sharers, activeSessionId: a.share.activeSessionId } : {}),
      },
    };
  };
  for (const a of lane) {
    out.push(app(a, { x: laneX, y }));
    y += (isFolded(a) ? FOLD_H : a.use.kind === "cua" ? CUA_H : APP_H) + APP_GAP;
  }
  if (moreApps !== 0) out.push(app(null, { x: laneX, y }, moreApps));
  const x2 = out.length > 0 ? laneX + APP_W + LANE_GAP : laneX;
  let y2 = 0;
  for (const a of big) {
    out.push(app(a, { x: x2, y: y2 }));
    y2 += (a.use.kind === "browser" ? BROWSER_H : EMBED_H) + APP_GAP * 2;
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
    <div className="enter-fade mx-7 -mb-1 flex items-center gap-2 self-start rounded-t-[12px] border border-b-0 border-[#d0bfff] bg-[#f3f0ff] px-3 pb-2 pt-1.5 text-[12px]">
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

/** 空画布：Excalidraw 欢迎页那样，手写字 + 手绘小人，指着下面的输入框。 */
function EmptyHint() {
  return (
    <div className="pointer-events-none absolute inset-0 z-[1] flex items-center justify-center pb-24">
      <div className="flex flex-col items-center gap-3 text-center">
        <div className="flex items-end gap-5 opacity-80">
          <StampIcon id="logo/terminal" height={46} />
          <StampIcon id="person/happy" height={92} />
          <StampIcon id="arch/web-globe" height={46} />
        </div>
        <div className="sw-hand text-[34px] leading-none text-[#b5b5c0]">Spatial Workspace</div>
        <div className="text-[13.5px] text-[#a5a5b0]">每个会话是一个小人，标着它在哪台 Dock 上（@本机:s1、@vps:s2）</div>
        <div className="text-[13px] text-[#a5a5b0]">单击选中并向它发话 · 双击打开完整对话 · ⇧ 拖拉框选多卡 · F / T 加分区与便签</div>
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
  onLeave: () => void;
  onClose: () => void;
  closeRef: { current: (() => void) | null };
  children: (close: () => void) => ReactNode;
}) {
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
        className={`flex h-[52px] shrink-0 items-center gap-2.5 pl-[92px] pt-1 ${split ? "pr-3" : "pr-[200px]"}`}
        data-tauri-drag-region
      >
        <button
          type="button"
          title="回到 2D（Esc）"
          onClick={close}
          className="sw-island motion-colors flex h-8 shrink-0 items-center gap-1.5 rounded-[8px] bg-white px-2.5 text-[12.5px] text-ink-2 hover:text-[#6965db]"
        >
          <ArrowLeft size={14} />
          2D
          <kbd className="rounded border border-[#dee2e6] px-1 font-mono text-[10px] text-ink-4">Esc</kbd>
        </button>
        <span className="sw-hand shrink-0 text-[22px] leading-none" style={{ color }}>
          {mention}
        </span>
        <span className="min-w-0 flex-1 truncate text-[17px] font-semibold text-ink">{title}</span>
        {agent && <span className="shrink-0 text-[12.5px] text-ink-4">· 子代理</span>}
        <StatusPill status={status} />
        <button
          type="button"
          title={split ? "恢复全屏 1D 对话" : "并排画布：左侧对话，右侧保持画布浏览器/白板可操作"}
          onClick={onToggleSplit}
          className={`sw-island motion-colors flex h-8 shrink-0 items-center gap-1 rounded-[8px] px-2 text-[12px] ${
            split ? "bg-[#e0dfff] font-medium text-[#030064]" : "bg-white text-ink-3 hover:text-[#6965db]"
          }`}
        >
          <Columns2 size={13} />
          <span className="max-[640px]:hidden">并排画布</span>
        </button>
      </div>
      <div ref={body} className="sw-1d-body relative flex min-h-0 flex-1 flex-col">
        {children(close)}
      </div>
    </div>
  );
}
