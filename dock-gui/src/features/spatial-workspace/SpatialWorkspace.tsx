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
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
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
import { ArrowLeft, X } from "lucide-react";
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
  saveBranches,
  TODO_W,
  ZOOM_MAX,
  ZOOM_MIN,
  type Branches as BranchState,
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
  type AppUse,
  FAR_ZOOM,
  hostColor,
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
import { ex } from "./theme";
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
  SessionPicker,
  TitleBlock,
  Toolbar,
  TopLeft,
  ZoomIsland,
  type Filter,
  type MentionTarget,
  type Tool,
} from "./chrome";

const NODE_TYPES = { session: SessionCard, todo: TodoCard, app: AppCard, agent: AgentCard };
const NO_FORKS: Forks = { todos: new Map(), apps: new Map() };
const EDGE_TYPES = { rough: RoughEdge };
type AnyNode = SessionNode | TodoNode | AppNode | AgentNode;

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

/** 撤销 / 重做的一格：摆放、成员、移出一起记（移出一张卡也能撤销）。 */
interface Snapshot {
  layout: Layout;
  members: Members;
  hidden: Hidden;
  /** 分叉出去的卡片：拖过的位置、关掉的。 */
  branches: BranchState;
}

type Group = { host: Host; sessions: SessionSummary[] };

function Workspace({ renderNewChat, renderSessionInput, renderSession, openClassic }: WorkspaceModeProps) {
  const hosts = useHosts();
  const fg = useGatewayId();
  const flow = useReactFlow<AnyNode>();
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [flowEl, setFlowEl] = useState<HTMLDivElement | null>(null);
  const hudRef = useRef<HTMLDivElement>(null);

  // ---- 本地状态：摆放 / 成员 / 移出，带撤销 ----
  const [snap, setSnap] = useState<Snapshot>(() => ({ layout: loadLayout(), members: loadMembers() ?? {}, hidden: loadHidden(), branches: loadBranches() }));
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
      return n;
    });
  }, []);
  const restore = useCallback((to: Snapshot) => {
    saveLayout(to.layout);
    saveMembers(to.members);
    saveHidden(to.hidden);
    saveBranches(to.branches);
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
  /** 在画布上「打开」过的 App 界面（会话 → 面板 kind）：Agent / 工具卡要开面板时，改开在画布上。 */
  const [opened, setOpened] = useState<Record<string, string[]>>({});
  /** 1D 正在收回：卡片先淡回来，和收回动画同时进行。 */
  const [leavingZoom, setLeavingZoom] = useState(false);
  const [tool, setTool] = useState<Tool>("select");
  const [spaceHeld, setSpaceHeld] = useState(false);
  const [filter, setFilter] = useState<Filter>("all");
  const [minimap, setMinimap] = useState(false);
  const [help, setHelp] = useState(false);
  const [picker, setPicker] = useState(false);
  const panning = tool === "hand" || spaceHeld;

  // 目标没了（移出、会话没了、主机断了）：取消。
  useEffect(() => {
    if (target && !groups.some((g) => g.host.id === target.host && g.sessions.some((s) => s.id === target.id))) setTarget(null);
  }, [groups, target]);

  // ---- 节点 / 连线 ----
  const agents = useAgents(groups);
  const forks = useForks(groups);
  const panelVersion = useToolPanelVersion();
  // 缩远了卡片只剩字：TODO 和子代理两个分叉先收起来，画面只留会话和来源箭头。
  const far = useViewportStore((v) => v.transform[2] < FAR_ZOOM);
  const desired = useMemo(
    () => buildNodes(groups, snap.layout, target, far ? new Map() : agents, far ? NO_FORKS : forks, filter, snap.branches, opened),
    // panelVersion：MCP App 的工具表到了 / 变了，哪些调用有界面跟着变。
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [groups, snap.layout, target, agents, forks, filter, far, snap.branches, opened, panelVersion],
  );
  const edges = useMemo(() => buildEdges(desired), [desired]);
  const [nodes, setNodes] = useState<AnyNode[]>(() => desired);
  useEffect(() => {
    // 换数据时保留 React Flow 量好的尺寸、拖动中的状态。
    setNodes((prev) => {
      const old = new Map(prev.map((n) => [n.id, n]));
      return desired.map((n) => {
        const was = old.get(n.id);
        if (!was) return n;
        // 正在拖 / 正在拉大小的：位置、大小用它手上的，别被数据刷新弹回去。
        if (was.resizing) return { ...was, ...n, measured: was.measured, resizing: true, position: was.position, width: was.width, height: was.height } as AnyNode;
        return { ...was, ...n, measured: was.measured, dragging: was.dragging, position: was.dragging ? was.position : n.position } as AnyNode;
      });
    });
  }, [desired]);
  const onNodesChange = useCallback((changes: NodeChangeset<AnyNode>) => setNodes((ns) => changes.applyTo(ns)), []);

  const onNodeDragStop: OnNodeDrag<AnyNode> = useCallback(
    (_e, _node, dragged) => {
      const moved = dragged.filter((n): n is SessionNode => n.type === "session");
      // 分叉出去的卡片拖过就记下（相对会话卡），以后照这个位置摆。
      const forked = dragged.filter((n): n is TodoNode | AppNode | AgentNode => n.type !== "session");
      if (!moved.length && !forked.length) return;
      commit((cur) => {
        const layout = moved.length ? { ...cur.layout } : cur.layout;
        for (const n of moved) {
          const k = cardKey(n.data.host, n.data.sessionId);
          // 拉过的大小留着，只换位置。
          layout[k] = { ...layout[k], x: Math.round(n.position.x), y: Math.round(n.position.y) };
        }
        const branches = forked.length ? { ...cur.branches } : cur.branches;
        for (const n of forked) {
          const k = branchKey(cardKey(n.data.host, n.data.sessionId), n.data.branch);
          branches[k] = { ...branches[k], x: Math.round(n.position.x), y: Math.round(n.position.y) };
        }
        return { ...cur, layout, branches };
      });
    },
    [commit],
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
        // 关掉过就重新放出来。
        const server = decodeURIComponent(kind.split(":")[1] ?? "");
        commitRef.current((cur) => {
          const k = branchKey(key, `app:mcp:${server}`);
          if (!cur.branches[k]?.closed) return cur;
          const { closed: _closed, ...rest } = cur.branches[k];
          return { ...cur, branches: { ...cur.branches, [k]: rest } };
        }, false);
        return true;
      }),
    [],
  );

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
      openAgent: (host, id, agentId) => doOpen(host, id, agentId),
      resizeCard: (host, id, box) =>
        commit((cur) => {
          const k = cardKey(host, id);
          const next = { x: Math.round(box.x), y: Math.round(box.y), w: Math.round(box.width), h: Math.round(box.height) };
          return { ...cur, layout: { ...cur.layout, [k]: next } };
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
      closeBranch: (host, id, branch, sig) => {
        if (branch.startsWith("app:mcp:")) {
          const key = cardKey(host, id);
          const server = branch.slice("app:mcp:".length);
          setOpened((o) => (o[key] ? { ...o, [key]: o[key].filter((k) => decodeURIComponent(k.split(":")[1] ?? "") !== server) } : o));
        }
        commit((cur) => {
          const k = branchKey(cardKey(host, id), branch);
          return { ...cur, branches: { ...cur.branches, [k]: { ...cur.branches[k], closed: sig } } };
        });
      },
    }),
    [doTarget, doOpen, commit],
  );

  const onNodeClick: NodeMouseHandler<AnyNode> = useCallback(
    (e, node) => {
      if (panning || node.type !== "session") return;
      if (e.shiftKey) doTarget(node.data.host, node.data.sessionId);
      else doOpen(node.data.host, node.data.sessionId);
    },
    [panning, doTarget, doOpen],
  );

  const tidy = useCallback(() => {
    // 整理只清位置，拉过的大小留着。
    commit((cur) => ({
      ...cur,
      layout: Object.fromEntries(
        Object.entries(cur.layout)
          .filter(([, v]) => v.w !== undefined || v.h !== undefined)
          .map(([k, v]) => [k, { w: v.w, h: v.h }]),
      ),
    }));
    window.setTimeout(() => fitAll(), 60);
  }, [commit, fitAll]);

  // ---- 快捷键（Excalidraw 那一套） ----
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      const typing = editing(e.target);
      if (e.key === "Escape") {
        if (help || picker) {
          setHelp(false);
          setPicker(false);
        } else if (zoomed) closeZoom.current?.();
        // 输入框里按 Esc 不该把它换成新对话。
        else if (target && !typing) setTarget(null);
        return;
      }
      // 1D 视图开着时画布的快捷键都不管（那是对话的地盘）。
      if (typing || zoomed) return;
      const mod = e.metaKey || e.ctrlKey;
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
      } else if (e.shiftKey && e.code === "Digit1") {
        e.preventDefault();
        fitAll();
      } else if (e.key === " ") {
        e.preventDefault();
        setSpaceHeld(true);
      } else if (e.key === "v" || e.key === "V") setTool("select");
      else if (e.key === "h" || e.key === "H") setTool("hand");
      else if (e.key === "m" || e.key === "M") setMinimap((m) => !m);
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
  }, [zoomed, target, help, picker, flow, undo, redo, fitAll, focusNewChat]);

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
  // 快捷提及条点了会话：往正挂着的输入框里插一个提及。
  const inserters = useRef(new Set<(key: string) => void>());
  const insertMention = useCallback((host: string, id: string) => {
    for (const fn of inserters.current) fn(`${host}\n${id}`);
  }, []);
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
        }
        return failed;
      },
      subscribe: (insert) => {
        inserters.current.add(insert);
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
  const empty = groups.every((g) => g.sessions.length === 0);

  return (
    <ActionsContext.Provider value={actions}>
      <div
        ref={(el) => {
          containerRef.current = el;
          setFlowEl(el);
        }}
        className={`sw-flow relative min-h-0 min-w-0 flex-1 ${panning ? "sw-panning" : ""} ${zoomed && !leavingZoom ? "sw-focus" : ""}`}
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
          onNodeDragStop={onNodeDragStop}
          onNodeClick={onNodeClick}
          onPaneClick={() => {
            setPicker(false);
            setHelp(false);
          }}
          nodesDraggable={!panning}
          elementsSelectable={false}
          nodesConnectable={false}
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

        {/* 左上：红绿灯 + 标题 + 统计 / 主机（整条能拖窗口） */}
        <TopLeft>
          <TitleBlock
            hosts={hosts}
            running={counts.running}
            waiting={counts.waiting}
            onConnect={(id) => void openGateway(id).catch((e) => store.reportError(e))}
            onNewChat={focusNewChat}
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
              onNewChat={() => focusNewChat(foregroundId())}
              onPick={() => setPicker((p) => !p)}
              onTidy={tidy}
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

        {/* 左下：缩放 + 撤销 */}
        <div data-sw-chrome className="pointer-events-none absolute bottom-4 left-4 z-10 flex gap-2">
          <ZoomIsland onFit={() => fitAll()} />
          <HistoryIsland canUndo={past.length > 0} canRedo={future.length > 0} onUndo={undo} onRedo={redo} />
        </div>

        {empty && <EmptyHint />}

        {/* 底部固定的输入框：画布怎么缩放都 1:1 待在这。上面一行快捷提及。 */}
        {hud && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 z-10 flex justify-center px-6 pb-1">
            <div ref={hudRef} className="sw-hud pointer-events-auto flex max-h-[70%] w-full max-w-[780px] flex-col">
              <MentionBar
                hosts={hosts}
                sessions={mentionTargets}
                target={target}
                newChatHost={fg}
                onHost={focusNewChat}
                onSession={insertMention}
                onClear={() => setTarget(null)}
              />
              <ComposerMentionsContext.Provider value={composerMentions}>{hud}</ComposerMentionsContext.Provider>
            </div>
          </div>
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
            onLeave={() => setLeavingZoom(true)}
            onClose={() => {
              setLeavingZoom(false);
              setZoomed(null);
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

function buildNodes(
  groups: Group[],
  layout: Layout,
  target: { host: string; id: string } | null,
  agents: Map<string, AgentChip[]>,
  forks: Forks,
  filter: Filter,
  saved: BranchState,
  opened: Record<string, string[]>,
): AnyNode[] {
  const all = groups.flatMap((g) => g.sessions.map((s) => ({ g, s, key: cardKey(g.host.id, s.id) })));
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
    const agentKids = agentNodes(host, s.id, agents.get(key) ?? [], dimmed, card).filter(isOpen);
    const agentsRight = agentKids.reduce((r, n) => Math.max(r, n.position.x + sizeOf(n).w), 0);
    const laneX = Math.max(card.w, agentsRight) + LANE_X_GAP;
    const kids: (TodoNode | AppNode | AgentNode)[] = [
      ...forkNodes(host, s.id, forks.todos.get(key) ?? [], forks.apps.get(key) ?? [], dimmed, opened[key] ?? [], (b) => !!saved[branchKey(key, b)]?.folded, laneX).filter(isOpen),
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
    all.map((c) => c.key),
    layout,
    (k) => footprint.get(k) ?? cardSize(layout, k),
  );
  const out: AnyNode[] = [];
  for (const { g, s, key } of all) {
    const host = g.host.id;
    const status = g.host.app ? statusOf(g.host.app, s.id) : "idle";
    const dimmed = filter !== "all" && status !== filter;
    const card = cardSize(layout, key);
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
        role: roleFigure(s.preset, s.presetId, s.lineage),
      },
    });
    out.push(...(kidsOf.get(key) ?? []));
  }
  return out;
}

/** 会话下面那一排子代理（小孩）：在跑的在前，放不下就留最后一格写「+N」（点开看那个会话）。 */
function agentNodes(host: string, sessionId: string, chips: AgentChip[], dimmed: boolean, card: { w: number; h: number }): AgentNode[] {
  if (chips.length === 0) return [];
  const shown = chips.length > AGENT_MAX ? chips.slice(0, AGENT_MAX - 1) : chips;
  const more = chips.length - shown.length;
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
  if (more > 0)
    out.push(
      node(shown.length, { host, sessionId, branch: "agent:+", sig: String(more), agentId: null, role: "", description: "", status: "idle", doing: null, message: null, more, dimmed }),
    );
  return out;
}

/**
 * 卡片右边分叉出去的东西，排成两列：
 * - 第一列（紧挨卡片）：TODO 从顶上往下排（在做 / 等你的提前，多了收成「+N 项」），下面接着桌面卡、别的 MCP 卡；
 * - 第二列：浏览器卡（大，能操作）。
 * 应用最近用的在前，多了收成「+N 个」。
 */
function forkNodes(
  host: string,
  sessionId: string,
  items: TodoItem[],
  uses: AppUse[],
  dimmed: boolean,
  opened: string[],
  folded: (branch: string) => boolean,
  /** TODO / 应用那一列的 x（相对会话）：会话右边，或子代理一排的右边。 */
  laneX: number,
): (TodoNode | AppNode)[] {
  const parentId = sessionNodeId(host, sessionId);
  const out: (TodoNode | AppNode)[] = [];
  let y = 0;
  if (items.length) {
    const rank: Record<TodoStatus, number> = { in_progress: 0, awaiting_user: 1, pending: 2, completed: 3, cancelled: 4 };
    // 原来的顺序是计划顺序：只把在做 / 等你的往前提，其余保持原样。
    const sorted = items.map((t, i) => ({ t, i })).sort((a, b) => Math.min(rank[a.t.status], 2) - Math.min(rank[b.t.status], 2) || a.i - b.i);
    const shown = sorted.length > TODO_MAX ? sorted.slice(0, TODO_MAX - 1) : sorted;
    const more = sorted.length - shown.length;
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
    if (more > 0) out.push(todo({ host, sessionId, branch: "todo:+", sig: String(more), text: "", status: "pending", more, dimmed }));
    y += 14;
  }
  // 用过的应用 + 这个会话在画布上「打开」过的 App 界面（还没调用过也有卡）。
  const panelOf = (u: AppUse) => (u.kind === "mcp" ? (u.recent.map((it) => toolPanelFor(it.name, it.arguments, host)).find(Boolean) ?? null) : null);
  const all: { use: AppUse; panel: string | null }[] = uses.map((u) => ({ use: u, panel: panelOf(u) }));
  for (const kind of opened) {
    if (all.some((a) => a.panel === kind)) continue;
    const server = decodeURIComponent(kind.split(":")[1] ?? "");
    const at = all.findIndex((a) => a.use.kind === "mcp" && a.use.server === server);
    if (at >= 0) all[at] = { ...all[at], panel: kind };
    else all.unshift({ use: { kind: "mcp", server, calls: 0, running: false, recent: [], url: null, shot: null, at: Date.now() }, panel: kind });
  }
  const shownApps = all.length > APP_MAX ? all.slice(0, APP_MAX - 1) : all;
  const moreApps = all.length - shownApps.length;
  // 大卡（能操作的：浏览器、带界面的 App）放第二列，小卡（桌面、通用 MCP）和折叠起来的小标签接在 TODO 下面。
  const branchOf = (u: AppUse) => `app:${u.kind}:${u.server}`;
  const isFolded = (a: { use: AppUse }) => folded(branchOf(a.use));
  const isBig = (a: { use: AppUse; panel: string | null }) => !isFolded(a) && (a.use.kind === "browser" || !!a.panel);
  const big = shownApps.filter(isBig);
  const lane = shownApps.filter((a) => !isBig(a));
  const app = (a: { use: AppUse; panel: string | null } | null, pos: { x: number; y: number }, more = 0): AppNode => {
    const use = a?.use ?? null;
    const branch = use ? branchOf(use) : "app:+";
    const bigCard = !!a && isBig(a);
    return {
      id: `app:${host}:${sessionId}:${branch}`,
      type: "app",
      parentId,
      position: pos,
      zIndex: bigCard ? 2 : 1,
      // 浏览器 / App 界面里面要留给操作：只认头上那条拖手。
      ...(bigCard ? { dragHandle: ".sw-drag" } : {}),
      data: { host, sessionId, branch, sig: use ? String(use.calls) : String(more), use, more, dimmed, panel: a?.panel ?? null, folded: !!a && isFolded(a) },
    };
  };
  for (const a of lane) {
    out.push(app(a, { x: laneX, y }));
    y += (isFolded(a) ? FOLD_H : a.use.kind === "cua" ? CUA_H : APP_H) + APP_GAP;
  }
  if (moreApps > 0) out.push(app(null, { x: laneX, y }, moreApps));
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
  for (const n of nodes) if (n.type === "session") sessions.set(n.id, n);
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
          // 线中间一颗折叠钮（「+N 个」那张没有）。
          ...(n.data.use ? { fold: { host: n.data.host, sessionId: n.data.sessionId, branch: n.data.branch, folded: n.data.folded } } : {}),
        },
      });
    } else if (n.type === "todo") {
      out.push({
        id: `e:${n.id}`,
        type: "rough",
        source: n.parentId!,
        sourceHandle: "todos",
        target: n.id,
        targetHandle: "in",
        selectable: false,
        data: { color: n.data.more ? ex("#ced4da") : todoColor(n.data.status), width: 1.2 },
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
      data: { color: ex("#868e96"), dashed: true, width: 1.4, label: lineageLabel(l) },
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
        <div className="text-[13px] text-[#a5a5b0]">在下面输入开新对话，或用工具栏的「放入会话」把已有的会话摆进来</div>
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
    <div className="sw-1d absolute inset-0 z-20 flex min-h-0 flex-col">
      {/* 头：回到 2D、短名、标题、状态——手写在画布上，不是窗口标题栏 */}
      <div ref={head} className="flex h-[52px] shrink-0 items-center gap-3 pl-[92px] pr-[200px] pt-1" data-tauri-drag-region>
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
        <span className="min-w-0 truncate text-[17px] font-semibold text-ink">{title}</span>
        {agent && <span className="shrink-0 text-[12.5px] text-ink-4">· 子代理</span>}
        <StatusPill status={status} />
      </div>
      <div ref={body} className="sw-1d-body relative flex min-h-0 flex-1 flex-col">
        {children(close)}
      </div>
    </div>
  );
}
