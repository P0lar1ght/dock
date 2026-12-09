// 窗口外壳：左侧栏 | 会话区 + 工具面板 | 底部终端。数据全部来自 Dock（dock/store.ts）。
// 这里只订阅应用级快照（`useApp`）；会话内容由 SessionPane 自己订阅，流式增量
// 不会让整个窗口重渲染。

import { Fragment, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { IN_TAURI, IconButton } from "./components/chrome";
import { ModeSwitch } from "./components/ModeSwitch";
import { openPath } from "@tauri-apps/plugin-opener";
import { FeatureHostContext, navPageFor, panelFor, workspaceModeFor, workspaceTakesPanel, type FeatureHost } from "./features/registry";
import {
  focusGateway,
  gatewayArg,
  gatewayStore,
  useGateways,
  lastSessionKey,
  openGateway,
  presetKey,
  mergeProjects,
  type DirProject,
  store,
  useApp,
  useForegroundStore,
  useGatewayId,
  useSubagents,
} from "./dock/store";
import { prefs, usePrefs } from "./dock/prefs";
import { matches } from "./dock/shortcuts";
import { pairingAccept } from "./dock/settingsApi";
import type { SessionSummary } from "./model";
import { LaunchSplash } from "./components/LaunchSplash";
import { PresetsPage, type PresetPageIntent } from "./components/preset/PresetsPage";
import { PluginsPage } from "./components/plugins/PluginsPage";
import { Settings, type SettingsSection } from "./components/settings/index";
import { DEFAULT_SPLIT, SplitDivider } from "./components/SplitDivider";
import { FloatingWindowControls, Sidebar, type SidebarProps } from "./components/Sidebar";
import { DeleteConfirm, RemoveProjectConfirm } from "./components/SessionMenu";
import { CreateProject } from "./components/CreateProject";
import { SubagentPage } from "./components/SubagentPage";
import type { SubagentTarget } from "./components/SubagentRows";
import { SessionInput, SessionPane } from "./components/SessionPane";
import { Workbench } from "./components/Workbench";
import { NewChat } from "./components/NewChat";
import { NotificationMenu } from "./components/NotificationMenu";
import { ToolPanel, type SidePanel } from "./components/ToolPanel";
import { BrowserPanel } from "./components/BrowserPanel";
import { FilesPanel } from "./components/FilesPanel";
import { DesktopPanel } from "./components/DesktopPanel";
import { CanvasPanel } from "./components/CanvasPanel";
import { SubagentPanel } from "./components/SubagentPanel";
import { TerminalDock } from "./components/TerminalDock";
import { PANELS, PanelControls, PanelGrip, openPanelWindow } from "./components/PanelChrome";
import { PanelStack } from "./components/PanelStack";
import { SideTabs, type SideTabMeta } from "./components/SideTabs";
import { surfaceKind } from "./features/plugins/panelKind";
import { PanelRight } from "lucide-react";
import { PullRequestsPage } from "./components/PullRequestsPage";
import { SchedulesPage } from "./components/SchedulesPage";
import { prefetchPrList } from "./dock/prApi";
import type { NavPage } from "./components/Sidebar";
import type { PathTarget } from "./components/markdown/pathLink";


const SPLIT_KEY = "dock-gui.splitRatio";
const SIDE_KEY = "dock-gui.sidePanelRatio";
/** 侧边聊天面板（features/side-chat 登记的 `sidechat`），跟着当前会话走。 */
const SIDE_CHAT = "sidechat:current";
/** 审查面板（features/turn-changes 登记的 `changes`）：工作区的 git diff + code-review 批注。 */
const REVIEW = "changes:worktree";
/** 开浏览器 / 文件 / 桌面面板时会话区占的比例（设计 turm、bam-alk：540 / 1440 偏窄，留够面板）。 */
const DEFAULT_SIDE = 0.42;
/** 右侧快捷面板（没开具体面板时那一列）的宽度。 */
const TOOL_PANEL_WIDTH = 220;

/** 切走时留下的工作区。终端、栏宽不在里面：那是这扇窗口的，不跟某台网关走。 */
interface WorkspaceSnap {
  history: { stack: (string | null)[]; index: number };
  subagentView: SubagentTarget | null;
  expanded: Set<string>;
  searching: boolean;
  navPage: NavPage | null;
  bench: string[];
  benchOpen: boolean;
  split: string | null;
  panes: Panes;
  panelOpen: boolean;
  finding: boolean;
  canvasTarget: { canvasId: string | null; seq: number } | null;
  fileTarget: (PathTarget & { threadId: string; seq: number }) | null;
  subagentTarget: { agentId: string | null; seq: number } | null;
  newChatSeed: NewChatSeed | null;
  savedPreset: string | null;
}

/** 新对话页预选的项目 / 预设（侧栏某个项目「新对话」进来）；`key` 让新对话页按新值重来。 */
interface NewChatSeed {
  cwd: string | null;
  presetId: string | null;
  key: number;
}

const workspaceSnaps = new Map<string, WorkspaceSnap>();

function freshWorkspace(gw: string): WorkspaceSnap {
  return {
    history: { stack: [null], index: 0 },
    subagentView: null,
    expanded: new Set(),
    searching: false,
    navPage: null,
    bench: [],
    benchOpen: false,
    split: null,
    panes: NO_PANES,
    panelOpen: true,
    finding: false,
    canvasTarget: null,
    fileTarget: null,
    subagentTarget: null,
    newChatSeed: null,
    savedPreset: localStorage.getItem(presetKey(gw)),
  };
}

export default function App() {
  const dock = useApp();
  const gw = useGatewayId();
  const fg = useForegroundStore();

  // 会话导航历史，给左上角的前进 / 后退用。`null` = 新对话页。
  const [history, setHistory] = useState<{ stack: (string | null)[]; index: number }>({ stack: [null], index: 0 });
  const activeSessionId = history.stack[history.index] ?? null;
  /** 主区域在看会话下面的一个子代理（侧栏点进来）；换会话就收起。 */
  const [subagentView, setSubagentView] = useState<SubagentTarget | null>(null);

  const [expanded, setExpanded] = useState(() => new Set<string>());
  const [sidebarCollapsed, setSidebarCollapsed] = useState(() => prefs.get().sidebarCollapsed);
  const [searching, setSearching] = useState(false);
  // 设置页开着时占满窗口；`null` = 没开。
  const [settings, setSettings] = useState<SettingsSection | null>(null);
  /** 侧栏导航打开的整页（Pull Request / 定时任务）：盖住会话区，去看会话就收起。 */
  const [navPage, setNavPage] = useState<NavPage | null>(null);
  // 「Agent 预设」整页要打开谁（`dock:open-presets { id?, create? }`）。
  const [presetIntent, setPresetIntent] = useState<PresetPageIntent | null>(null);
  useEffect(() => {
    const openPresets = (e: Event) => {
      const d = (e as CustomEvent<{ id?: string; create?: boolean } | undefined>).detail ?? {};
      setSettings(null);
      setBenchOpen(false);
      setPresetIntent({ ...d, key: Date.now() });
      setNavPage("presets");
    };
    const openPlugins = () => {
      setSettings(null);
      setBenchOpen(false);
      setNavPage("plugins");
    };
    // 连接横条「连接设置」：令牌失效时去网关页换一个。
    const openSection = (e: Event) => setSettings((e as CustomEvent<SettingsSection>).detail);
    window.addEventListener("dock:open-presets", openPresets);
    window.addEventListener("dock:open-plugins", openPlugins);
    window.addEventListener("dock:open-settings", openSection);
    return () => {
      window.removeEventListener("dock:open-presets", openPresets);
      window.removeEventListener("dock:open-plugins", openPlugins);
      window.removeEventListener("dock:open-settings", openSection);
    };
  }, []);
  // 拆到工作台的会话（会话头「单独面板」）；`benchOpen` = 会话区正在画工作台。
  const [bench, setBench] = useState<string[]>([]);
  const [benchOpen, setBenchOpen] = useState(false);
  // 右侧分屏里的会话（⌘ 点侧栏会话打开）；`null` = 没分屏。
  const [split, setSplit] = useState<string | null>(null);
  const [splitRatio, setSplitRatio] = useState(() => Number(localStorage.getItem(SPLIT_KEY)) || DEFAULT_SPLIT);
  const saveSplitRatio = (r: number) => localStorage.setItem(SPLIT_KEY, String(r));
  /** 右侧区域（快捷面板 / 面板栈）是否展开；收起时这一栏宽度过渡到 0。 */
  const [panelOpen, setPanelOpen] = useState(true);
  // 打开右侧的面板：先把右侧区域展开（收着用快捷键也要能开出来），再翻页。
  const showSide = useCallback(() => setPanelOpen(true), []);
  /** 右侧这一栏所在的行：分割条的比例按整行算（栏收进 wrapper 后不再按父元素算）。 */
  const rowRef = useRef<HTMLDivElement>(null);
  /**
   * 主行的实际宽度（像素）：右侧那一栏按比例算成像素宽度。
   * 不用百分比宽度：flex item 上的 `width: 58%` 在 WKWebView 里会塌成内容宽度，
   * 面板就只占内容那点、右边空一大片（左侧栏也是按像素给的）。
   */
  const [rowWidth, setRowWidth] = useState(0);
  useLayoutEffect(() => {
    const el = rowRef.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setRowWidth(el.clientWidth));
    ro.observe(el);
    setRowWidth(el.clientWidth);
    return () => ro.disconnect();
  }, []);
  /**
   * 右侧打开的面板（叠成一本书，见 PanelStack）；每种最多一个，开着时替掉右侧快捷面板。
   * `kinds` 是标签 / 书页顺序（开的先后，翻页不挪位），`active` 是翻到的那页。
   */
  const [panes, setPanes] = useState<Panes>(NO_PANES);
  const sidePanels = panes.kinds;
  const activePanel = panes.active ?? sidePanels[sidePanels.length - 1];
  /** 悬停在哪一页上（标签行和书页共用）：标签亮起、那一页翻开一半给看一眼。 */
  const [hoveredPanel, setHoveredPanel] = useState<SidePanel | null>(null);
  /** 正在拖出窗口的那一栏（描蓝 + 提示）。 */
  const [poppingPanel, setPoppingPanel] = useState<SidePanel | null>(null);
  /** 对话流里的画布卡点进来要看哪块。 */
  const [canvasTarget, setCanvasTarget] = useState<{ canvasId: string | null; seq: number } | null>(null);
  /** 对话流里点了文件路径：文件面板要打开的文件（`seq` 变了就开）。 */
  const [fileTarget, setFileTarget] = useState<(PathTarget & { threadId: string; seq: number }) | null>(null);
  /** 子代理卡点进来要看的子代理（`seq` 变了面板就切过去）。 */
  const [subagentTarget, setSubagentTarget] = useState<{ agentId: string | null; seq: number } | null>(null);
  const [sideRatio, setSideRatio] = useState(() => Number(localStorage.getItem(SIDE_KEY)) || DEFAULT_SIDE);
  const saveSideRatio = (r: number) => localStorage.setItem(SIDE_KEY, String(r));
  /** 文件面板的快速打开（⌘P）开着没有。 */
  const [finding, setFinding] = useState(false);
  const [terminalOpen, setTerminalOpen] = useState(true);
  // 侧栏「+」创建项目的对话框。
  const [creatingProject, setCreatingProject] = useState(false);
  // 从项目进新对话：新对话页预选这个目录（和预设）。
  const [newChatSeed, setNewChatSeed] = useState<NewChatSeed | null>(null);
  const newChatIn = (cwd: string, presetId: string | null = null) => {
    setNewChatSeed({ cwd, presetId, key: Date.now() });
    navigate(null);
  };
  // 侧栏项目右键「移除项目…」等确认的项目。
  const [removingProject, setRemovingProject] = useState<DirProject | null>(null);
  // 侧栏右键「删除…」等确认的会话。
  const [deleting, setDeleting] = useState<string | null>(null);

  // 当前预设：GUI 自己记住（品牌行下拉），没选过就用 Dock 的默认。新对话用它，侧栏只列它的会话。
  // 每台网关一份 key，几台同时开着不会互相覆盖。
  const [savedPreset, setSavedPreset] = useState(() => localStorage.getItem(presetKey(gw)));
  // 网关一切，同一帧里换回那台的工作区（会话、面板、预设）。栏宽和终端留在这扇窗口上。
  const [boundGw, setBoundGw] = useState(gw);
  if (gw !== boundGw) {
    workspaceSnaps.set(boundGw, {
      history,
      subagentView,
      expanded: new Set(expanded),
      searching,
      navPage,
      bench: [...bench],
      benchOpen,
      split,
      panes,
      panelOpen,
      finding,
      canvasTarget,
      fileTarget,
      subagentTarget,
      newChatSeed,
      savedPreset,
    });
    const next = workspaceSnaps.get(gw) ?? freshWorkspace(gw);
    setHistory(next.history);
    setSubagentView(next.subagentView);
    setExpanded(next.expanded);
    setSearching(next.searching);
    setNavPage(next.navPage);
    setBench(next.bench);
    setBenchOpen(next.benchOpen);
    setSplit(next.split);
    setPanes(next.panes);
    setPanelOpen(next.panelOpen);
    setFinding(next.finding);
    setCanvasTarget(next.canvasTarget);
    setFileTarget(next.fileTarget);
    setSubagentTarget(next.subagentTarget);
    setNewChatSeed(next.newChatSeed);
    setSavedPreset(next.savedPreset);
    setSettings(null);
    setCreatingProject(false);
    setRemovingProject(null);
    setDeleting(null);
    setPoppingPanel(null);
    setBoundGw(gw);
  }
  const newChatPreset =
    (savedPreset && dock.presets.some((p) => p.id === savedPreset && p.available) ? savedPreset : null) ??
    dock.defaultPreset;
  const pickNewChatPreset = (id: string) => {
    localStorage.setItem(presetKey(gw), id);
    setSavedPreset(id);
  };
  // 日常聊天的预设（设置「常规 › 日常聊天预设」）：空 = 跟默认预设。
  const chatPresetPref = usePrefs().chatPreset;
  const chatPreset = dock.presets.some((p) => p.id === chatPresetPref && p.available) ? chatPresetPref : newChatPreset;
  // 设置页「常规 › 默认预设」改的是同一个 key。
  useEffect(() => {
    const onPick = (e: Event) => setSavedPreset((e as CustomEvent<string>).detail);
    window.addEventListener("dock:new-chat-preset", onPick);
    return () => window.removeEventListener("dock:new-chat-preset", onPick);
  }, []);

  const activeSession = dock.sessions.find((s) => s.id === activeSessionId) ?? null;

  /**
   * 新对话页换计算机：主界面切到那台 Dock，并停在它的新对话页（不回到它上次看的会话）。
   * 项目 / 预设 / 模型都换成那台的（新对话页按前台网关取）。没打开的远程先连上。
   */
  const pickComputer = (target: string) => {
    if (target === gw) return;
    const snap = workspaceSnaps.get(target);
    if (snap) {
      const { stack, index } = snap.history;
      if (stack[index] !== null) snap.history = { stack: [...stack.slice(0, index + 1), null], index: index + 1 };
      snap.subagentView = null;
      snap.navPage = null;
      snap.newChatSeed = null;
    }
    if (target === "local") focusGateway(null);
    else void openGateway(target).catch((e) => store.reportError(e));
  };
  const subagentState = useSubagents(activeSession?.id ?? null);
  const subagentsRunning = subagentState.order.filter((id) => subagentState.byId[id].info.status === "running").length;
  // 告诉 store 正在看哪个会话：它跑完不算通知，看了就从「刚完成」里移出。
  useEffect(() => store.focus([activeSessionId, split]), [activeSessionId, split, gw]);
  // 最近看过的会话的目录：新对话页默认归到这里。
  // 最近看过的项目目录记在哪台网关上：换了计算机，别把这台的路径带到那台。
  const [lastCwdSeen, setLastCwd] = useState({ gw: "", cwd: "" });
  useEffect(() => {
    // 日常聊天的目录是 Dock 建的临时目录，不当「最近的项目」。
    if (activeSession && !activeSession.chat) setLastCwd({ gw, cwd: activeSession.cwd });
  }, [activeSession, gw]);
  // 没有最近会话可跟时用「常规 › 默认项目目录」。那是本机路径：只在看本机 Dock 时用。
  const prefDir = usePrefs().projectDir;
  const projectDir = gw === "local" ? prefDir : "";
  const lastCwd = (lastCwdSeen.gw === gw ? lastCwdSeen.cwd : "") || projectDir;
  /** PR 页的项目下拉：侧栏「项目」里的目录（所有预设），同一目录只算一个。 */
  const dirProjects = useMemo(() => mergeProjects(dock.groups), [dock.groups]);
  const prProjects = useMemo(() => dirProjects.map((p) => ({ name: p.name, path: p.path })), [dirProjects]);

  // 记住在看的会话；启动拿到会话列表后按偏好回到它（只做一次）。
  useEffect(() => {
    if (activeSessionId) localStorage.setItem(lastSessionKey(gw), activeSessionId);
  }, [activeSessionId, gw]);
  const restored = useRef(new Set<string>());
  useEffect(() => {
    if (restored.current.has(gw) || dock.sessions.length === 0) return;
    restored.current.add(gw);
    const last = localStorage.getItem(lastSessionKey(gw));
    if (prefs.get().restoreSession && last && !activeSessionId && dock.sessions.some((x) => x.id === last)) navigate(last);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [dock.sessions, gw]);

  // 「网关与设备 › 允许网页连接」只作用在本机 Dock：每次连上按偏好再设一次。
  useEffect(() => {
    if (gw === "local" && dock.connection === "open" && !prefs.get().acceptPairing) void pairingAccept(false).catch(() => {});
  }, [dock.connection, gw]);

  // 选中的会话：展开它所在的项目（侧栏「项目」按目录合成一行）。放在 effect 里：新开的会话要等
  // `thread/list` 刷新后才出现在树里。日常聊天只在「最近」里，没有要展开的。
  const revealKey = activeSession && !activeSession.chat ? `dir:${activeSession.home}` : "";
  useEffect(() => {
    if (!revealKey) return;
    setExpanded((prev) => (prev.has(revealKey) ? prev : new Set(prev).add(revealKey)));
  }, [revealKey]);

  const navigate = useCallback(
    (sessionId: string | null) => {
      // 看壳内的会话就从工作台视图回来（工作台里的格子照旧留着）；整页也收起。
      setBenchOpen(false);
      setNavPage(null);
      setSubagentView(null);
      if (sessionId === activeSessionId) return;
      // 要看的正是分屏里那个：挪到主面板，分屏关掉（同一个会话不开两份）。
      if (sessionId && sessionId === split) setSplit(null);
      setHistory(({ stack, index }) => ({ stack: [...stack.slice(0, index + 1), sessionId], index: index + 1 }));
      if (sessionId) store.select(sessionId);
    },
    [activeSessionId, split],
  );

  // 从工作区模式打开别的主机上的会话（见 openClassic）：网关切过来之后再导航。
  const pendingOpen = useRef<{ gw: string; id: string } | null>(null);
  useEffect(() => {
    const p = pendingOpen.current;
    if (!p || p.gw !== gw) return;
    pendingOpen.current = null;
    navigate(p.id);
  }, [gw, navigate]);

  // 分叉出来的新会话（侧栏右键、对话里「从这里分叉」）：切过去。
  useEffect(() => store.onOpenThread(navigate), [navigate, gw]);

  // 对话流里的画布卡「打开」：开画布面板，切到那个会话（卡片在分屏里时）和那块画布。
  useEffect(
    () =>
      store.onOpenCanvas((threadId, canvasId) => {
        navigate(threadId);
        showSide();
        setPanes((p) => frontPane(p, "canvas"));
        setCanvasTarget((t) => ({ canvasId, seq: (t?.seq ?? 0) + 1 }));
      }),
    [navigate, showSide, gw],
  );

  // 对话流里点了行内代码里的文件路径：开文件面板，切到那个会话，打开那个文件。
  useEffect(
    () =>
      store.onOpenFile((threadId, target) => {
        navigate(threadId);
        setFinding(false);
        showSide();
        setPanes((p) => frontPane(p, "files"));
        setFileTarget((t) => ({ ...target, threadId, seq: (t?.seq ?? 0) + 1 }));
      }),
    [navigate, showSide, gw],
  );

  // Agent 请用户在浏览器里接手（handoff_to_user）：当前会话有还没答的接手请求就打开浏览器
  // 面板（它跟着这个会话的活动标签页）。实时推来的、切过去时历史里才加载出来的都算；
  // 别的会话发来的不抢焦点，侧栏照样标「等你回答」。用户关掉面板后不再自己弹回来。
  const handoffPending = useSyncExternalStore(fg.subscribe, () =>
    activeSessionId ? fg.pendingHandoff(activeSessionId) : false,
  );
  useEffect(() => {
    if (handoffPending) setPanes((p) => frontPane(p, "browser"));
  }, [handoffPending, activeSessionId]);

  // 来源链接、分叉点标记：主面板切到那个会话（要滚到哪一轮由对话流自己从 store 取）。
  useEffect(() => store.onOpenSession((id) => navigate(id)), [navigate, gw]);

  // 子代理卡 / 会话头「N 个子代理在跑」：开子代理面板，切到那个会话和那个子代理。
  useEffect(
    () =>
      store.onOpenSubagent((threadId, agentId) => {
        navigate(threadId);
        showSide();
        setPanes((p) => frontPane(p, "subagents"));
        setSubagentTarget((t) => ({ agentId, seq: (t?.seq ?? 0) + 1 }));
      }),
    [navigate, showSide, gw],
  );

  // 别台的会话（Spatial 里按 GatewayScope 画的）发出的「打开…」（画布卡、文件路径、来源链接、子代理、
  // 分叉）：经典界面只认前台。先切到那台，等这里按那台换好工作区、上面几个订阅换到那台之后，
  // 再在那台上照原样发一次。两段 effect 要排在上面那些订阅后面（同一次提交里按顺序跑）。
  const hostIds = useGateways()
    .entries.map((e) => e.id)
    .join("\n");
  const pendingRun = useRef<{ gw: string; run: () => void } | null>(null);
  useEffect(() => {
    const offs: (() => void)[] = [];
    for (const id of hostIds ? hostIds.split("\n") : []) {
      if (id === gw) continue;
      const s = gatewayStore(id);
      if (!s) continue;
      const later = (run: () => void) => {
        pendingRun.current = { gw: id, run };
        focusGateway(id === "local" ? null : id);
      };
      offs.push(
        s.onOpenThread((threadId) => later(() => s.openThread(threadId))),
        s.onOpenCanvas((threadId, canvasId) => later(() => s.openCanvas(threadId, canvasId))),
        s.onOpenFile((threadId, target) => later(() => s.openFile(threadId, target))),
        s.onOpenSession((sessionId) => later(() => s.openSession(sessionId, s.peekJump(sessionId)))),
        s.onOpenSubagent((threadId, agentId) => later(() => s.openSubagent(threadId, agentId))),
      );
    }
    return () => offs.forEach((off) => off());
  }, [gw, hostIds]);
  useEffect(() => {
    const p = pendingRun.current;
    if (!p || p.gw !== gw) return;
    pendingRun.current = null;
    p.run();
  }, [gw]);

  /** ⌘ 点会话：在右侧分屏打开（已经在主面板的不重复开）。 */
  const openSplit = (sessionId: string) => {
    if (sessionId === activeSessionId) return;
    setSplit(sessionId);
    store.select(sessionId);
  };
  /** 会话头「单独面板」：拆到工作台，会话区切到工作台视图。 */
  const detach = (id: string) => {
    setBench((b) => (b.includes(id) ? b : [...b, id]));
    setBenchOpen(true);
    if (id === split) setSplit(null);
  };
  const undock = (id: string) => setBench((b) => b.filter((x) => x !== id));
  const benchSessions = bench
    .map((id) => dock.sessions.find((s) => s.id === id))
    .filter((s): s is SessionSummary => !!s);
  // 工作台空了（收回、关掉、会话被删）就回壳内视图。
  useEffect(() => {
    if (benchSessions.length === 0) setBenchOpen(false);
  }, [benchSessions.length]);

  const splitSession = dock.sessions.find((s) => s.id === split) ?? null;
  // 分屏的会话被删了 / 不见了：收起分屏。
  useEffect(() => {
    if (split && dock.sessions.length > 0 && !splitSession) setSplit(null);
  }, [split, splitSession, dock.sessions.length]);

  const goto = (index: number) => {
    const target = history.stack[index];
    setHistory((h) => ({ ...h, index }));
    if (target) store.select(target);
  };

  const toggle = (id: string) =>
    setExpanded((prev) => {
      const next = new Set(prev);
      if (!next.delete(id)) next.add(id);
      return next;
    });

  /** PR 页「让 Agent review」：用编码预设在那个项目开新会话，把 review 请求发进去。 */
  const agentReview = async (cwd: string, prompt: string) => {
    const presetId = dock.presets.some((p) => p.id === "code") ? "code" : newChatPreset;
    if (!presetId) return;
    const id = await store.startThread(cwd, presetId);
    if (!id) return;
    navigate(id);
    await store.send(id, prompt);
  };

  const toggleSidebar = useCallback(() => setSidebarCollapsed((v) => !v), []);
  // 终端是本机 shell：连远程 Dock 时不开（会话目录在远端）。
  const toggleTerminal = useCallback(() => !dock.remote && setTerminalOpen((v) => !v), [dock.remote]);
  const toggleBrowser = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, "browser"));
  }, [showSide]);
  const toggleDesktop = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, "desktop"));
  }, [showSide]);
  const toggleCanvas = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, "canvas"));
  }, [showSide]);
  const toggleSubagents = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, "subagents"));
  }, [showSide]);
  // 侧边聊天是功能面板（features/side-chat），跟着当前会话走。
  const toggleSideChat = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, SIDE_CHAT));
  }, [showSide]);
  const toggleReview = useCallback(() => {
    showSide();
    setPanes((p) => togglePane(p, REVIEW));
  }, [showSide]);
  const toggleFiles = useCallback(() => {
    setFinding(false);
    showSide();
    setPanes((p) => togglePane(p, "files"));
  }, [showSide]);
  const addPanel = (kind: SidePanel) => {
    showSide();
    setPanes((p) => frontPane(p, kind));
  };
  const closePanel = (kind: SidePanel) => {
    if (kind === "files") setFinding(false);
    setPanes((p) => closePane(p, kind));
  };
  // 功能（插件面板等）的轻提示：会话区顶部居中，2 秒淡出。
  const [toast, setToast] = useState<{ text: string; key: number } | null>(null);
  useEffect(() => {
    if (!toast) return;
    const t = setTimeout(() => setToast(null), 2000);
    return () => clearTimeout(t);
  }, [toast]);
  const featureHost: FeatureHost = {
    // 插件面板已经开成独立窗：提到前面，别在右侧再开一份。
    openPanel: (kind) => {
      // 工作区模式开着：它要自己画（Spatial 把 App 界面画在画布上）就不开右侧面板。
      if (prefs.get().workspaceMode && workspaceTakesPanel(kind)) return;
      if (!IN_TAURI || !panelFor(kind)?.poppable) return addPanel(kind as SidePanel);
      void invoke<boolean>("focus_panel_window", { panel: kind, gateway: gatewayArg() }).then(
        (focused) => focused || addPanel(kind as SidePanel),
        () => addPanel(kind as SidePanel),
      );
    },
    closePanel: (kind) => closePanel(kind as SidePanel),
    toast: (text) => setToast({ text, key: Date.now() }),
  };

  useEffect(() => {
    // 键位可在「设置 › 键盘快捷键」改（dock/shortcuts.ts）。
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented) return;
      if (matches(e, "toggleSidebar")) {
        e.preventDefault();
        toggleSidebar();
      } else if (matches(e, "openSettings")) {
        e.preventDefault();
        setSettings((s) => (s ? null : "general"));
      } else if (matches(e, "toggleTerminal")) {
        e.preventDefault();
        toggleTerminal();
      } else if (matches(e, "toggleBrowser")) {
        e.preventDefault();
        toggleBrowser();
      } else if (matches(e, "toggleDesktop")) {
        e.preventDefault();
        toggleDesktop();
      } else if (matches(e, "toggleCanvas")) {
        e.preventDefault();
        toggleCanvas();
      } else if (matches(e, "toggleSideChat") && store.canSideChat()) {
        e.preventDefault();
        toggleSideChat();
      } else if (matches(e, "quickOpen")) {
        // 打开文件面板并弹快速打开（已经开着也弹）。
        e.preventDefault();
        setPanes((p) => frontPane(p, "files"));
        setFinding(true);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [toggleSidebar, toggleTerminal, toggleBrowser, toggleDesktop, toggleCanvas, toggleSideChat]);

  // 工作区模式（features/registry 的 registerWorkspaceMode）：开着时盖住整个窗口，经典界面照旧挂着。
  // 侧栏里去别处（会话、新对话、整页、通知）先回经典界面，免得跳到被盖住的那层看不见。
  // 切换走右上角的模式开关（ModeSwitch）：两边画在同一个位置，盖层从开关那里圆形展开 / 收回去。
  const workspaceModeId = usePrefs().workspaceMode;
  const WorkspaceMode = workspaceModeFor(workspaceModeId);
  /** 这次切换从哪展开 / 收回（开关中心，视口坐标）；启动时恢复上次的模式不做动画。 */
  const modeOrigin = useRef<{ x: number; y: number } | null>(null);
  const setWorkspaceMode = useCallback((id: string) => {
    const el = [...document.querySelectorAll<HTMLElement>("[data-mode-switch]")].find(
      (e) => !e.closest("[inert]") && e.getBoundingClientRect().width > 0,
    );
    const r = el?.getBoundingClientRect();
    modeOrigin.current = r ? { x: r.x + r.width / 2, y: r.y + r.height / 2 } : { x: window.innerWidth - 90, y: 22 };
    prefs.set("workspaceMode", id);
  }, []);
  /** 挂着的模式层：收回动画放完才卸。 */
  const [modeLayer, setModeLayer] = useState(WorkspaceMode);
  const modeLayerRef = useRef<HTMLDivElement>(null);
  /** 正在放的展开 / 收回动画：再切一次先停掉它（收回放到一半又切回来，不能等它放完把层卸了）。 */
  const modeAnim = useRef<Animation | null>(null);
  useLayoutEffect(() => {
    const o = modeOrigin.current;
    if (WorkspaceMode && modeLayer !== WorkspaceMode) {
      setModeLayer(WorkspaceMode); // 先挂上，下一次再做展开（圆心留着给那一次）
      return;
    }
    modeOrigin.current = null;
    modeAnim.current?.cancel();
    modeAnim.current = null;
    const el = modeLayerRef.current;
    const animate = !!el && !!o && !window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (WorkspaceMode) {
      if (animate) modeAnim.current = revealFrom(el!, o!, false);
    } else if (modeLayer) {
      if (!animate) return setModeLayer(undefined);
      const a = revealFrom(el!, o!, true);
      modeAnim.current = a;
      // 放完时还在经典界面才卸（中途又切回模式的话，这次动画已经被上面 cancel 掉，不会走到这）。
      a.onfinish = () => {
        if (modeAnim.current === a && !prefs.get().workspaceMode) setModeLayer(undefined);
      };
    }
  }, [WorkspaceMode, modeLayer]);
  const modeSwitch = <ModeSwitch mode={WorkspaceMode?.id ?? ""} onPick={setWorkspaceMode} />;

  /**
   * 折叠右侧这一栏的按钮：展开时它在右侧面板的头栏最右（跟分屏 / 新窗口 / 关闭同一组、同一基线），
   * 收起时它在会话顶栏右端 —— 两处都在窗口右上角同一个位置。
   */
  // 模式开关挨着它（左边）：两样都钉在窗口右上角。
  const sideToggle = useMemo(
    () => (
      <div className="flex shrink-0 items-center gap-2">
        {modeSwitch}
        <IconButton
          icon={PanelRight}
          label={panelOpen ? "收起侧边面板" : "展开侧边面板"}
          size={15}
          onClick={() => setPanelOpen((v) => !v)}
          className="size-7"
        />
      </div>
    ),
    [panelOpen, WorkspaceMode, setWorkspaceMode],
  );

  /** 这一页能不能开成独立窗口：内置面板都能，功能面板要 Rust 侧认这种 kind（登记时说了 poppable）。 */
  const canPopOut = (kind: SidePanel) => !!activeSession && (PANELS.some((p) => p.kind === kind) || !!panelFor(kind)?.poppable);
  /**
   * 「再叠一页」和「在新窗口打开」统一放在顶上标签行右边（折叠按钮左边），对着翻到的那页；
   * 各面板头栏里不再各放一份（头栏只放面板自己的动作，放不下的进「⋯」）。
   */
  const tabActions = activePanel && (
    <PanelControls
      open={sidePanels}
      onSplit={addPanel}
      onPopOut={
        canPopOut(activePanel)
          ? () => void openPanelWindow(activePanel, activeSession!.id).then((ok) => ok && closePanel(activePanel))
          : null
      }
    />
  );

  /** 右侧一栏：面板本身 + 头栏的拖手（拖出窗口）。窗口动作在标签行（tabActions）。 */
  const renderPanel = (kind: SidePanel) => {
    const sessionId = activeSession?.id ?? null;
    const onClose = () => closePanel(kind);
    const lead = sessionId && (
      <PanelGrip
        kind={kind}
        sessionId={sessionId}
        onDragging={(on) => setPoppingPanel(on ? kind : null)}
        onPopOut={onClose}
      />
    );
    const controls = null;
    if (kind === "browser")
      return <BrowserPanel sessionId={sessionId} onClose={onClose} lead={lead} controls={controls} />;
    if (kind === "desktop")
      return <DesktopPanel sessionId={sessionId} onClose={onClose} lead={lead} controls={controls} />;
    if (kind === "canvas")
      return <CanvasPanel sessionId={sessionId} target={canvasTarget} onClose={onClose} lead={lead} controls={controls} />;
    if (kind === "subagents")
      return <SubagentPanel sessionId={sessionId} target={subagentTarget} onClose={onClose} lead={lead} controls={controls} />;
    // 功能登记的面板（插件面板 `plugin:<id>`）。拖出 / 新窗口要 Rust 侧认这种 kind，没认的就不给。
    const feature = panelFor(kind);
    if (feature) {
      const Panel = feature.Panel;
      return (
        <Panel
          kind={kind}
          sessionId={sessionId}
          onClose={onClose}
          lead={feature.poppable ? lead : null}
          controls={controls}
        />
      );
    }
    return (
      <FilesPanel
        key={sessionId ?? "none"}
        sessionId={sessionId}
        cwd={activeSession?.cwd ?? null}
        target={fileTarget?.threadId === sessionId ? fileTarget : null}
        // 开过就清掉：面板换会话 / 关了再开会重挂，别把上一次点的又开一遍。
        onTargetHandled={() => setFileTarget(null)}
        finding={finding}
        onFinding={setFinding}
        onClose={onClose}
        lead={lead}
        controls={controls}
      />
    );
  };

  // 连接状态画在会话区顶部的横条里（ConnectionBanner）；侧栏只报连上之后的错误。
  const status = dock.connection === "open" ? dock.error : null;

  const leaving =
    <A extends unknown[]>(fn: (...args: A) => void) =>
    (...args: A) => {
      if (WorkspaceMode) setWorkspaceMode("");
      fn(...args);
    };

  const sidebarProps: SidebarProps = {
    groups: dock.groups,
    activeSessionId,
    expanded,
    runningIds: dock.running,
    waitingIds: dock.waiting,
    finished: dock.finished,
    status,
    presets: dock.presets,
    newChatPreset,
    onSetNewChatPreset: pickNewChatPreset,
    notifications: (rail) => <NotificationMenu app={dock} onOpen={leaving(navigate)} rail={rail} />,
    canGoBack: history.index > 0,
    canGoForward: history.index < history.stack.length - 1,
    onToggleSidebar: toggleSidebar,
    onBack: () => goto(Math.max(0, history.index - 1)),
    onForward: () => goto(Math.min(history.stack.length - 1, history.index + 1)),
    onNewChat: leaving(() => {
      setNewChatSeed(null);
      navigate(null);
    }),
    onToggle: toggle,
    onSelectSession: leaving((id: string, asSplit?: boolean) => (asSplit ? openSplit(id) : navigate(id))),
    activeSubagent: subagentView,
    onSelectSubagent: leaving((target: SubagentTarget) => {
      navigate(target.threadId);
      setSubagentView(target);
    }),
    onSessionAction: (id, action) => {
      const session = dock.sessions.find((s) => s.id === id);
      if (action === "open") leaving(navigate)(id);
      else if (action === "split") leaving(openSplit)(id);
      else if (action === "detach") {
        store.select(id);
        detach(id);
      } else if (action === "window")
        invoke("open_chat_window", { sessionId: id, gateway: gatewayArg(), x: 0, y: 0 }).catch(store.reportError);
      else if (action === "copy-id") navigator.clipboard.writeText(id);
      else if (action === "fork")
        void store.fork(id).then((error) => error && store.reportError(new Error(`分叉失败：${error}`)));
      else if (action === "finder") session && !dock.remote && openPath(session.cwd).catch(() => {});
      else if (action === "disconnect") store.disconnect(id);
      else if (action === "delete") setDeleting(id);
    },
    onRenameSession: (id, title) => store.rename(id, title),
    onCreateProject: () => setCreatingProject(true),
    // 一行是一个目录：各预设下的同目录项目一起改。
    onRenameProject: (project, name) => {
      for (const m of project.members) store.renameProject(m.groupId, project.path, name);
    },
    onProjectAction: (project, action) => {
      if (action === "pin" || action === "unpin") {
        for (const m of project.members) store.pinProject(m.project.id, action === "pin");
      } else if (action === "copy-path") navigator.clipboard.writeText(project.path);
      else if (action === "finder") !dock.remote && openPath(project.path).catch(store.reportError);
      else if (action === "disconnect-all") for (const m of project.members) void store.disconnectProject(m.project.id);
      else if (action === "remove") setRemovingProject(project);
    },
    onNewChatIn: leaving(newChatIn),
    splitSessionId: split,
    onOpenSettings: () => setSettings("general"),
    onOpenPage: leaving((page: NavPage) => {
      setBenchOpen(false);
      setNavPage(page);
    }),
    activePage: navPage,
    onPrefetchPage: (page) => {
      const cwd = activeSession?.cwd ?? lastCwd ?? prProjects[0]?.path;
      if (page === "pull-requests" && cwd) prefetchPrList(cwd);
    },
    searching,
    onSearch: (open) => {
      if (open) setSidebarCollapsed(false);
      setSearching(open);
    },
  };

  // 功能登记的整页（记忆图谱）：宿主只按 key 找，不认识具体是哪一页。
  const FeaturePage = navPageFor(navPage);
  // 整页（Pull Request、定时任务、插件、预设、记忆图谱）只盖会话列：开着时右侧那一栏收起，整页照旧占满到窗口右边，
  // 底部终端照旧露在下面。进整页直接收（整页自己淡入），回会话时右栏照常展开。
  const fullPage = navPage === "pull-requests" || navPage === "schedules" || navPage === "presets" || navPage === "plugins" || !!FeaturePage;
  const sideShown = panelOpen && !fullPage;

  return (
    <FeatureHostContext.Provider value={featureHost}>
    <div className={`glass-window relative flex h-full w-full overflow-hidden bg-window ${settings ? "settings-open" : ""}`}>
      {/* 设置页盖在最上层：底下的会话、终端照常挂着，关掉回来什么都不丢。 */}
      {settings && (
        <div className="settings-layer absolute inset-0 z-40">
          <Settings section={settings} onSection={setSettings} onClose={() => setSettings(null)} />
        </div>
      )}
      {/* 侧栏：折叠 = 整列收起（宽度过渡到 0），收起的部分不再参与交互（inert）。
          收起后左上角只剩 App 固定画的那组窗口按钮（见 FloatingWindowControls）。 */}
      <div
        inert={sidebarCollapsed || !!WorkspaceMode}
        aria-hidden={sidebarCollapsed || undefined}
        className={`shrink-0 overflow-hidden transition-[width] duration-[var(--dur-slow)] ease-[var(--ease-out)] ${
          sidebarCollapsed ? "w-0" : "w-[248px]"
        }`}
      >
        <Sidebar {...sidebarProps} />
      </div>
      {sidebarCollapsed && !WorkspaceMode && <FloatingWindowControls {...sidebarProps} />}
      {/* 第一次连 Dock 慢时盖住整窗；本机一般连得快，根本不出现。 */}
      <LaunchSplash app={dock} />
      {creatingProject && (
        <CreateProject
          presets={dock.presets}
          defaultPreset={newChatPreset}
          onCancel={() => setCreatingProject(false)}
          onCreate={(p) => {
            setCreatingProject(false);
            store.addProject(p);
            // 展开到这个项目，新对话页预选好它和建时选的预设，直接能发第一条。
            setExpanded((prev) => new Set(prev).add(`dir:${p.cwd}`));
            newChatIn(p.cwd, p.presetId);
          }}
        />
      )}
      {removingProject && (
        <RemoveProjectConfirm
          name={removingProject.name}
          sessions={removingProject.sessions.length}
          onCancel={() => setRemovingProject(null)}
          onConfirm={async () => {
            const project = removingProject;
            setRemovingProject(null);
            for (const m of project.members) await store.removeProject(m.groupId, project.path);
            // 正在看的会话属于这个项目：回新对话页；分屏里的收起。
            if (project.sessions.some((s) => s.id === activeSessionId)) navigate(null);
            if (project.sessions.some((s) => s.id === split)) setSplit(null);
          }}
        />
      )}
      {deleting && (
        <DeleteConfirm
          onCancel={() => setDeleting(null)}
          onConfirm={async () => {
            const id = deleting;
            setDeleting(null);
            if (!(await store.remove(id))) return;
            // 删的正开着：主面板回新对话页，分屏 / 工作台里的收起。
            if (id === activeSessionId) navigate(null);
            if (id === split) setSplit(null);
            undock(id);
          }}
        />
      )}
      {/* 右侧那一栏以外是会话列：上面是会话区 / 整页 / 工作台，下面是底部终端。终端只在这一列下面，
          不横穿右侧那一栏（右栏整列高）。终端在 gw 的 Fragment 外面：换网关、开关工作台都不卸载，shell 不断。 */}
      <div ref={rowRef} className="relative flex min-h-0 min-w-0 flex-1">
        <div inert={!!WorkspaceMode} className="flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="relative flex min-h-0 min-w-0 flex-1">
          <Fragment key={gw}>
          {navPage === "pull-requests" && (
            <PullRequestsPage
              projects={prProjects}
              initialPath={activeSession?.cwd ?? lastCwd ?? null}
              onAgentReview={agentReview}
              insetLeft={sidebarCollapsed}
            />
          )}
          {navPage === "schedules" && (
            <SchedulesPage
              sessions={dock.sessions}
              onOpenSession={navigate}
              initialSessionId={activeSessionId}
              insetLeft={sidebarCollapsed}
            />
          )}
          {navPage === "presets" && (
            <PresetsPage
              key={gw}
              insetLeft={sidebarCollapsed}
              intent={presetIntent}
              defaultPreset={newChatPreset}
              onOpenMcp={() => setSettings("mcp")}
              onStartChat={(id) => {
                // 用这个预设开新对话：设成新对话默认，回到新对话页就是选中它。
                pickNewChatPreset(id);
                setNewChatSeed({ cwd: activeSession?.cwd ?? (lastCwd || null), presetId: id, key: Date.now() });
                navigate(null);
              }}
            />
          )}
          {navPage === "plugins" && (
            <PluginsPage insetLeft={sidebarCollapsed} cwd={activeSession?.cwd ?? (lastCwd || null)} />
          )}
          {FeaturePage && (
            <FeaturePage.Page
              key={navPage}
              insetLeft={sidebarCollapsed}
              cwd={activeSession?.cwd ?? (lastCwd || null)}
              projects={prProjects}
            />
          )}
          {benchOpen ? (
            <Workbench
              sessions={benchSessions}
              windowControls={sidebarCollapsed ? sidebarProps : null}
              onDock={(id) => {
                undock(id);
                navigate(id);
              }}
              onClose={undock}
              onPopOut={undock}
            />
          ) : (
            <div className="relative flex min-w-0" style={{ flex: "1 1 0%" }}>
              {/* 会话列吃满剩余：右侧那一栏按像素给定宽度（见下面 wrapper 的 style），
                  这里若再按 sideRatio 分一份 grow，两边加起来不满 100%，右边会空一块。 */}
              {toast && (
                <div key={toast.key} className="toast-2s pointer-events-none absolute inset-x-0 top-14 z-20 flex justify-center">
                  <span className="rounded-lg bg-ink/90 px-3 py-1.5 text-xs font-medium text-white shadow-lg">{toast.text}</span>
                </div>
              )}
              <div className="flex min-w-0 flex-col" style={{ flex: split ? `${splitRatio} 1 0%` : "1 1 0%" }}>
                {subagentView && activeSession && subagentView.threadId === activeSession.id ? (
                  <SubagentPage
                    session={activeSession}
                    agentId={subagentView.agentId}
                    onBack={() => setSubagentView(null)}
                    windowControls={sidebarCollapsed ? sidebarProps : null}
                    panelOpen={panelOpen}
                    sideToggle={panelOpen ? undefined : sideToggle}
                  />
                ) : (
                <SessionPane
                  session={activeSession}
                  windowControls={sidebarCollapsed ? sidebarProps : null}
                  panelOpen={panelOpen}
                  sideToggle={panelOpen || split ? undefined : sideToggle}
                  onDetach={activeSession ? () => detach(activeSession.id) : undefined}
                  onDeleted={() => navigate(null)}
                  onOpenSlot={(slot) => featureHost.openPanel(surfaceKind(slot))}
                  // 关左边：右边那个挪过来当主面板。
                  // 关左边：右边那个挪过来当主面板。
                  onClosePane={
                    split
                      ? () => {
                          const next = split;
                          setSplit(null);
                          navigate(next);
                        }
                      : undefined
                  }
                  empty={
                    <NewChat
                      key={`${gw}:${newChatSeed?.key ?? 0}`}
                      presets={dock.presets}
                      defaultPreset={newChatPreset}
                      chatPreset={chatPreset}
                      projects={dirProjects}
                      initialCwd={newChatSeed ? newChatSeed.cwd : projectDir || null}
                      initialPreset={newChatSeed?.presetId ?? null}
                      remoteName={dock.remote?.name ?? null}
                      onPickComputer={pickComputer}
                      canChat={dock.connection !== "open" || store.canChat()}
                      onStarted={navigate}
                      onManagePresets={() => window.dispatchEvent(new CustomEvent("dock:open-presets", { detail: {} }))}
                    />
                  }
                />
                )}
              </div>
              {split && splitSession && (
                <>
                  <SplitDivider onRatio={setSplitRatio} onCommit={saveSplitRatio} />
                  <div className="enter-fade flex min-w-0 flex-col" style={{ flex: `${1 - splitRatio} 1 0%` }}>
                    <SessionPane
                      session={splitSession}
                      windowControls={null}
                      panelOpen={panelOpen}
                      sideToggle={panelOpen ? undefined : sideToggle}
                      onDetach={() => detach(splitSession.id)}
                      onDeleted={() => setSplit(null)}
                      onClosePane={() => setSplit(null)}
                      onOpenSlot={(slot) => featureHost.openPanel(surfaceKind(slot))}
                      showConnection={false}
                      empty={null}
                    />
                  </div>
                </>
              )}
            </div>
          )}
          </Fragment>
          </div>
          <TerminalDock
            open={terminalOpen && !dock.remote}
            cwd={activeSession?.cwd ?? lastCwd ?? "~"}
            onClose={() => setTerminalOpen(false)}
          />
        </div>
        {/* 右侧那一栏跟着网关换。 */}
        <Fragment key={gw}>
          {/* 右侧区域：没开具体面板时是快捷面板，开了是面板栈。收起 = 这一栏宽度过渡到 0、
              内容淡出（窗口右上角那个「侧边面板」按钮统一管，见 docs/MOTION.md「面板」）。 */}
          {!benchOpen && (
            <div
              inert={!sideShown || !!WorkspaceMode}
              aria-hidden={!sideShown || undefined}
              className={`flex min-w-0 shrink-0 overflow-hidden ${
                fullPage ? "" : "transition-[width] duration-[var(--dur-slow)] ease-[var(--ease-out)]"
              }`}
              style={{ width: sideShown ? (sidePanels.length ? Math.round(rowWidth * (1 - sideRatio)) : TOOL_PANEL_WIDTH) : 0 }}
            >
              {sidePanels.length > 0 ? (
                <>
                  <SplitDivider
                    measureRef={rowRef}
                    onRatio={setSideRatio}
                    onCommit={saveSideRatio}
                    defaultRatio={DEFAULT_SIDE}
                  />
                  {/* 上面一行标签（当前打开的面板，点一下翻过去），下面才是面板内容。 */}
                  <div className="side-stack flex min-w-0 w-full flex-1 flex-col border-l border-line-soft">
                    <SideTabs
                      kinds={sidePanels}
                      active={activePanel}
                      meta={panelMeta}
                      badge={(kind) => (kind === "subagents" ? subagentsRunning : 0)}
                      hovered={hoveredPanel}
                      onHover={setHoveredPanel}
                      onPick={addPanel}
                      actions={tabActions}
                      sideToggle={sideToggle}
                    />
                    <PanelStack
                      kinds={sidePanels}
                      active={activePanel}
                      hovered={hoveredPanel}
                      onHover={setHoveredPanel}
                      render={renderPanel}
                      meta={panelMeta}
                      badge={(kind) => (kind === "subagents" ? subagentsRunning : 0)}
                      overlay={(kind) => (poppingPanel === kind ? <PoppingOverlay /> : null)}
                      onFront={addPanel}
                    />
                  </div>
                </>
              ) : (
                <ToolPanel
                  terminalOpen={terminalOpen}
                  onToggleTerminal={toggleTerminal}
                  onToggleBrowser={toggleBrowser}
                  onToggleFiles={toggleFiles}
                  onToggleDesktop={toggleDesktop}
                  onToggleCanvas={toggleCanvas}
                  onToggleSubagents={toggleSubagents}
                  subagentsRunning={subagentsRunning}
                  onToggleSideChat={store.canSideChat() ? toggleSideChat : undefined}
                  onToggleReview={store.canReview() ? toggleReview : undefined}
                  // 入口行（插件面板、MCP 应用）：在右侧开一页，不弹独立窗。
                  onOpenFeature={(kind) => addPanel(kind as SidePanel)}
                  sideChatActive={!!activeSession && dock.asides.has(activeSession.id)}
                  open={sideShown}
                  sideToggle={sideToggle}
                />
              )}
            </div>
          )}
        </Fragment>
      </div>
      {/* 工作区模式盖住整个窗口（侧栏也盖住）：经典界面照旧挂在下面，切回来什么都不丢。
          不在按网关换 key 的 Fragment 里，模式里换主机不重挂。设置页（z-40）仍在它上面。 */}
      {modeLayer && (
        <div
          ref={modeLayerRef}
          inert={!WorkspaceMode}
          className="glass-pane glass-page absolute inset-0 z-30 flex min-h-0 min-w-0 bg-pane"
        >
          <modeLayer.Mode
            renderNewChat={(onStarted) => (
              <NewChat
                key={gw}
                bare
                draftScope={`workspace:${modeLayer.id}`}
                presets={dock.presets}
                defaultPreset={newChatPreset}
                chatPreset={chatPreset}
                projects={dirProjects}
                initialCwd={projectDir || null}
                initialPreset={null}
                remoteName={dock.remote?.name ?? null}
                onPickComputer={pickComputer}
                canChat={dock.connection !== "open" || store.canChat()}
                onStarted={onStarted}
                onManagePresets={leaving(() => window.dispatchEvent(new CustomEvent("dock:open-presets", { detail: {} })))}
              />
            )}
            renderSessionInput={(session) => (
              <SessionInput
                session={session}
                onOpenSlot={leaving((slot: string) => featureHost.openPanel(surfaceKind(slot)))}
                className="flex min-h-0 w-full flex-col"
              />
            )}
            renderSession={(session, onClose) => (
              <SessionPane
                bare
                session={session}
                windowControls={null}
                onDeleted={onClose}
                showConnection={false}
                onOpenSlot={leaving((slot: string) => featureHost.openPanel(surfaceKind(slot)))}
                empty={null}
              />
            )}
            openClassic={(sessionId, host) => {
              setWorkspaceMode("");
              if (!sessionId) return;
              const at = !host || host === "local" ? "local" : host;
              if (at === gw) return navigate(sessionId);
              // 别的主机上的会话：先切网关，等这里按那台换好工作区（同一帧里 setHistory）再打开，
              // 不然会记进原来那台的导航历史。
              pendingOpen.current = { gw: at, id: sessionId };
              focusGateway(at === "local" ? null : at);
            }}
          />
        </div>
      )}
    </div>
    </FeatureHostContext.Provider>
  );
}

/** 右侧打开的面板：`kinds` 是标签 / 书页顺序（开的先后，翻页不挪位），`active` 是翻到的那页。 */
type Panes = { kinds: SidePanel[]; active: SidePanel | null };

const NO_PANES: Panes = { kinds: [], active: null };

/** 和 kind 算同一种：登记成 `single` 的功能面板同前缀只留一页（两个「审查」合成一页，用面板里的下拉切）。 */
function samePane(kind: SidePanel): (k: SidePanel) => boolean {
  const prefix = kind.includes(":") ? kind.slice(0, kind.indexOf(":")) : null;
  const single = prefix !== null && !!panelFor(kind)?.single;
  return (k) => k === kind || (single && k.startsWith(`${prefix}:`));
}

/** 去掉几页：翻到的那页被去掉就翻到它左边那页（左边是翻过的，多半刚看过），左边没有就右边。 */
function dropPanes(p: Panes, gone: (k: SidePanel) => boolean): Panes {
  const kinds = p.kinds.filter((k) => !gone(k));
  if (!kinds.length) return NO_PANES;
  if (p.active !== null && !gone(p.active)) return { kinds, active: p.active };
  const at = p.active === null ? p.kinds.length : p.kinds.indexOf(p.active);
  const left = p.kinds.slice(0, at).filter((k) => !gone(k)).pop();
  const right = p.kinds.slice(at + 1).find((k) => !gone(k));
  return { kinds, active: left ?? right ?? kinds[kinds.length - 1] };
}

/**
 * 翻到这一页：开着就翻过去（标签不挪位），没开就加在最后。
 * 同前缀只留一页的功能面板就地换掉那一页，位置不变。
 */
function frontPane(p: Panes, kind: SidePanel): Panes {
  if (p.kinds.includes(kind)) return { kinds: p.kinds, active: kind };
  const same = samePane(kind);
  const at = p.kinds.findIndex(same);
  if (at < 0) return { kinds: [...p.kinds, kind], active: kind };
  return { kinds: p.kinds.flatMap((k, i) => (i === at ? [kind] : same(k) ? [] : [k])), active: kind };
}

/** 快捷键 / 快捷面板：每种面板一个开关。翻到的就是它就合上，开着没翻到就翻过去，没开就打开。 */
function togglePane(p: Panes, kind: SidePanel): Panes {
  const same = samePane(kind);
  if (p.active !== null && same(p.active)) return dropPanes(p, same);
  const open = p.kinds.filter(same);
  return frontPane(p, open[open.length - 1] ?? kind);
}

/** 关掉这一页。 */
function closePane(p: Panes, kind: SidePanel): Panes {
  return p.kinds.includes(kind) ? dropPanes(p, (k) => k === kind) : p;
}

/** 拖出窗口时盖在那一栏上：描蓝 + 提示（同工作台的格子）。 */
/** 标签行上的名字和图标：内置面板查 PANELS，功能面板查它登记的 label / icon。 */
function panelMeta(kind: SidePanel): SideTabMeta {
  const builtin = PANELS.find((p) => p.kind === kind);
  if (builtin) return { label: builtin.label, icon: builtin.icon };
  const feature = panelFor(kind);
  const label = typeof feature?.label === "function" ? feature.label(kind) : feature?.label;
  return { label: label || kind.split(":")[0], icon: feature?.icon ?? PanelRight };
}

function PoppingOverlay() {
  return (
    <>
      <div className="pointer-events-none absolute inset-0 z-10 rounded-lg ring-2 ring-inset ring-accent" />
      <div className="enter-fade pointer-events-none absolute inset-x-0 top-14 z-10 flex justify-center">
        <span className="rounded-full bg-ink/80 px-3 py-1 text-[11px] font-medium text-white shadow-lg">
          拖到窗口外松手，开成独立窗口
        </span>
      </div>
    </>
  );
}

/**
 * 工作区模式层的圆形展开（`reverse` = 收回）：圆心是右上角模式开关，半径到窗口最远的角。
 * 展开稍慢、收回稍快，都用减速曲线。
 */
function revealFrom(el: HTMLElement, origin: { x: number; y: number }, reverse: boolean): Animation {
  const box = el.getBoundingClientRect();
  const x = origin.x - box.x;
  const y = origin.y - box.y;
  const r = Math.hypot(Math.max(x, box.width - x), Math.max(y, box.height - y));
  const small = `circle(14px at ${x}px ${y}px)`;
  const big = `circle(${Math.ceil(r)}px at ${x}px ${y}px)`;
  return el.animate(
    [
      { clipPath: small, opacity: 0.6 },
      { clipPath: big, opacity: 1 },
    ],
    { duration: reverse ? 420 : 560, easing: "cubic-bezier(0.2, 0, 0, 1)", direction: reverse ? "reverse" : "normal", fill: "both" },
  );
}
