// Dock 画布 MCP App 的界面（规范 io.modelcontextprotocol/ui 2026-01-26）：Excalidraw 画板 + 交互式 HTML 卡片。
//
// - 场景在服务器上（按项目），这里经只给界面用的工具 `canvas_load` / `canvas_save` 读写；
// - Agent 加的图形先是骨架（pending）：这里用 Excalidraw 的 `convertToExcalidrawElements` 画成完整
//   元素（算箭头路径、排标签），再存回去（`consumed`）；
// - 用户改的：按元素 `version` 只存变了的，同时把「改了什么、选中了什么」交给模型（updateModelContext）；
// - Agent 改的：收到 tool-result（或轮询发现 `rev` 变了）就重载，用 `reconcileElements` 合并；
// - 内联（Gen UI）只看不改，点「在面板中编辑」请求 fullscreen，宿主把它放进常驻面板。
// - 面板里那份还给宿主几颗界面工具（viewTools.ts：选中、视野、挪视图、截图），模型经宿主调。
// - Agent 还在写参数时（tool-input-partial），先画半透明的草稿、高亮要动的图形，画布跟着 Agent
//   的光标走（live.ts 算位置）；结果到了换成真的。草稿不存回去、不交给模型。
// - HTML 卡片（cards.tsx）：画板上的 embeddable 元素，页面跑在只开 allow-scripts 的子 iframe 里，碰不到这里的
//   AppBridge；选中时下方浮操作栏（版本、铺满面板、导出），报错 / 页面想发的话用户点了才发给 Agent。

import "./shim";
import { StrictMode, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createRoot } from "react-dom/client";
import {
  CaptureUpdateAction,
  Excalidraw,
  MainMenu,
  convertToExcalidrawElements,
  reconcileElements,
  restoreElements,
} from "@excalidraw/excalidraw";
import "@excalidraw/excalidraw/index.css";
import { App, applyHostStyleVariables, type McpUiHostContext } from "@modelcontextprotocol/ext-apps";
import { sortByRemoteOrder, viewportOf, within } from "./geometry";
import { loadMergedLibraryItems, savePersonalLibraryItems } from "./library";
import { isLive, LIVE_PREFIX, livePlan, matchesPageQuery } from "./live";
import { blobToBase64, exportVideo } from "./exportVideo";
import { BoardCard, CARD_CSS, CardFull, CardLayer, cardInfo, cardShots, cards, isCardLink, swapCards, type CardActions, type CardApi } from "./cards";
import { mathFileId, typeset } from "./math";
import { splitArrowEnds } from "./skeleton";
import { DirectorOverlay, SPEEDS, StepsPanel, type LiveStepPreview, type PlayMode } from "./steps";
import {
  buildTimeline,
  cameraAt,
  camToAppState,
  freshRun,
  latestRun,
  resolveCamera,
  remapTime,
  spokenLines,
  stepAt,
  type ActiveCue,
  type Cam,
  type CamSeg,
  type Timeline,
  type TraceStep,
  type Viewport,
} from "./timeline";
import { clipBytes, Narration, type Clip } from "./narration";
import { Voice, voiceSupported } from "./voice";
import { TabsBar, type PageMeta } from "./tabs";
import { installViewTools, type ViewApi } from "./viewTools";

/* eslint-disable @typescript-eslint/no-explicit-any */
type El = Record<string, any> & { id: string; type: string; version: number; isDeleted?: boolean };
type Api = {
  getSceneElementsIncludingDeleted: () => readonly El[];
  getAppState: () => Record<string, any>;
  getFiles: () => Record<string, any>;
  updateScene: (scene: Record<string, unknown>) => void;
  addFiles: (files: unknown[]) => void;
  scrollToContent: (target?: unknown, opts?: Record<string, unknown>) => void;
  history?: { clear: () => void };
};
interface Scene {
  rev: number;
  page?: string;
  pageTitle?: string;
  activePage?: string;
  manifestRev?: number;
  pages?: PageMeta[];
  elements: El[];
  pending: Record<string, any>[];
  appState: Record<string, any>;
  files: Record<string, any>;
  trace?: TraceStep[];
}

const INLINE_HEIGHT = 420;
const SAVE_DELAY = 700;
const POLL_MS = 2500;
/** 草稿的不透明度（0–100）。 */
const LIVE_OPACITY = 45;
/** 调用结束后 Agent 光标再停一会儿再收起。 */
const CURSOR_LINGER_MS = 1500;
/** 画布上下盖着的工具条（屏幕像素）：Agent 画的东西要落在这圈里面才算看得见。 */
const VIEW_PAD = { top: 72, right: 40, bottom: 80, left: 40 };

/** 这些元素整个看得见（不被工具条挡住）。 */
function inView(a: { getAppState: () => Record<string, any> }, els: readonly El[]): boolean {
  const view = viewportOf(a.getAppState() as never);
  return els.every((e) => within(e as never, view, VIEW_PAD));
}

/** 低于这个缩放画的东西看不清：Agent 开始画时先把它正在画的地方拉近（最多 100%）。 */
const READABLE_ZOOM = 0.5;

/** 画布上的 Agent（Excalidraw 的协作者）。 */
const AGENT = "dock-agent";
/**
 * Excalidraw 0.18 不看 `color`，光标颜色按 `id` 的哈希取色相（hsl(色相, 100%, 83%)）：
 * 这个 id 落在 210（浅蓝，和状态条同色系）。
 */
const AGENT_ID = "dock-agent-12";
const AGENT_COLOR = { background: "#0a84ff", stroke: "#0a84ff" };

/**
 * 是否锁定为仅预览（不编辑、不写回、不推送模型上下文）：
 * 1) 宿主支持 `fullscreen` 面板切换（如 Dock 桌面端）时，内联 `inline` 卡片锁定为只读，避免和全屏面板抢写；
 * 2) 不支持 `fullscreen` 的标准 SEP-1865 宿主（如 Antigravity）中，带 `containerDimensions.maxHeight`
 *    限高约束的属于对话流内联预览卡片，固定为只读预览小窗；右侧 `aux_pane` 与左侧 `global` 视图填满容器，开放完整编辑与上下文同步。
 */
function isReadOnlyPreview(hostCtx?: McpUiHostContext | null): boolean {
  const supportsFullscreen = Boolean(hostCtx?.availableDisplayModes?.includes("fullscreen"));
  if (supportsFullscreen) {
    return (hostCtx?.displayMode ?? "inline") !== "fullscreen";
  }
  const dims = (hostCtx as { containerDimensions?: { maxHeight?: unknown } } | null | undefined)?.containerDimensions;
  return typeof dims?.maxHeight === "number";
}

const app = new App({ name: "dock-canvas", version: "0.1.0" }, { tools: { listChanged: true } }, { autoResize: false });
/** 当前画布（界面工具用）。 */
let currentApi: ViewApi | null = null;
const toolsChanged = installViewTools(
  app,
  () => currentApi,
  () => !isReadOnlyPreview(app.getHostContext()),
);
/** 只连一次（开发时 StrictMode 会把 effect 跑两遍）。 */
let connecting: Promise<void> | null = null;
/** 第一次载入也只做一次（同上）：两遍各画一份骨架会多出元素。 */
let firstLoad: Promise<Record<string, any>> | null = null;
let initialized = false;

async function tool(name: string, args: Record<string, unknown> = {}): Promise<Record<string, any>> {
  const r = await app.callServerTool({ name, arguments: args });
  if (r.isError) {
    const text = (r.content ?? []).map((b: any) => (b.type === "text" ? b.text : "")).join("\n");
    throw new Error(text || `${name} 失败`);
  }
  return (r.structuredContent ?? {}) as Record<string, any>;
}

/** 合成一句旁白（服务器按 config.toml 的 [tts] 去要，合成过的走缓存）。 */
async function fetchClip(text: string): Promise<Clip> {
  const r = await tool("canvas_speech", { text });
  if (typeof r.audio !== "string" || typeof r.seconds !== "number") throw new Error("语音服务没有回音频");
  return { seconds: r.seconds, base64: r.audio };
}

function hashSeed(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0) || 1;
}

/**
 * 骨架 → 完整元素。箭头连到已有的完整元素时，那一端先从骨架里拿掉（Excalidraw 会把引用的
 * 图形另画一份），画完再自己补绑定；箭头的位置服务器已经按两端算好了。
 * 带 `customData.dockStampPart` 的图章子元素已是完整 Excalidraw 元素（含 `freedraw`），直接走 `restoreElements`。
 */
function materialize(pending: Record<string, any>[], existing: readonly El[]): { made: El[]; touched: El[]; files: Record<string, any>[] } {
  if (pending.length === 0) return { made: [], touched: [], files: [] };
  const files: Record<string, any>[] = [];
  const pendingIds = new Set(pending.map((p) => p.id));
  const byId = new Map(existing.filter((e) => !e.isDeleted).map((e) => [e.id, e]));
  const rawParts: Record<string, any>[] = [];
  const skeletons: Record<string, any>[] = [];
  for (const p of pending) {
    // 图章子元素、HTML 卡片（embeddable）：服务器给的就是整元素，补齐默认字段即可（convert 不认 embeddable）。
    if (typeof p.customData?.dockStampPart === "string" || p.type === "embeddable") {
      const min = typeof p.customData?.dockMinVersion === "number" ? p.customData.dockMinVersion : 1;
      const { dockMinVersion: _, ...restCustom } = p.customData ?? {};
      rawParts.push({
        ...p,
        seed: typeof p.seed === "number" ? p.seed : hashSeed(String(p.id ?? "part")),
        version: Math.max(typeof p.version === "number" ? p.version : 1, min),
        versionNonce: typeof p.versionNonce === "number" ? p.versionNonce : hashSeed(`vn:${String(p.id ?? "part")}`),
        updated: typeof p.updated === "number" ? p.updated : Date.now(),
        isDeleted: false,
        customData: Object.keys(restCustom).length ? restCustom : undefined,
      });
      continue;
    }
    let copy: Record<string, any> = { ...p };
    // 公式：MathJax 排成 SVG 图片（同步）；排不了就用红字把 TeX 原样摆出来，并带上错误。
    const math = p.customData?.dockMath;
    if (math && typeof math.tex === "string" && !p.fileId) {
      const fontSize = typeof math.fontSize === "number" ? math.fontSize : 28;
      const color = typeof math.color === "string" ? math.color : "#1e1e1e";
      try {
        const t = typeset(math.tex, fontSize, color);
        const fileId = mathFileId(math.tex, fontSize, color);
        files.push({ id: fileId, mimeType: "image/svg+xml", dataURL: t.dataURL, created: Date.now() });
        const align = typeof math.align === "string" ? math.align : "left";
        const ax = typeof math.anchorX === "number" ? math.anchorX : null;
        const x = ax === null || align === "left" ? p.x : align === "center" ? ax - t.width / 2 : ax - t.width;
        copy = { ...copy, fileId, x, width: t.width, height: t.height, status: "saved", scale: [1, 1] };
      } catch (e) {
        const { dockMath: _, ...rest } = p.customData ?? {};
        copy = {
          type: "text", id: p.id, x: p.x, y: p.y, text: math.tex, fontSize: Math.min(24, fontSize), strokeColor: "#e03131",
          customData: { ...rest, dockMathError: String((e as Error)?.message ?? e) },
        };
      }
    }
    skeletons.push(copy);
  }
  // 箭头端点：Excalidraw 绑不上的（图片等、或已在画布上的）拿掉，画完自己补。
  const split = splitArrowEnds(skeletons, new Map([...byId.values()].map((e) => [e.id, e.type])));
  skeletons.splice(0, skeletons.length, ...split.skeletons);
  const outside = split.manual;
  const converted = skeletons.length
    ? (convertToExcalidrawElements(skeletons as never, { regenerateIds: false }) as unknown as El[])
    : [];
  const restoredParts = rawParts.length
    ? (restoreElements(rawParts as never, null, { refreshDimensions: true, repairBindings: true }) as unknown as El[])
    : [];
  // 重用了删掉的 id：版本要压过墓碑，不然合并时墓碑赢（服务器在 customData 里记了下限）。
  // 框里的标签是 convert 另生的文字元素，不带 customData：用它那个框的下限（服务器已把标签墓碑算进去）。
  const mins = new Map<string, number>();
  for (const e of converted) if (typeof e.customData?.dockMinVersion === "number") mins.set(e.id, e.customData.dockMinVersion);
  const cleanConverted = converted.map((e) => {
    // textAlign center / right 的文字：量出真宽度后照服务器给的锚点重摆。
    const anchor = e.customData?.dockAnchor;
    if (anchor && typeof anchor.x === "number" && e.type === "text") {
      const w = Math.abs(e.width ?? 0);
      e.x = anchor.align === "right" ? anchor.x - w : anchor.x - w / 2;
      const { dockAnchor: _a, ...rest } = e.customData ?? {};
      e.customData = Object.keys(rest).length ? rest : undefined;
    }
    const min = e.customData?.dockMinVersion ?? (e.containerId ? mins.get(e.containerId) : undefined);
    if (typeof min !== "number") return e;
    const { dockMinVersion: _, ...rest } = e.customData ?? {};
    return { ...e, version: Math.max(e.version, min), customData: Object.keys(rest).length ? rest : undefined };
  });
  // 标签文字的 id 定死成「<容器>-label」：两个界面各画一遍也合并成同一个元素，不会多出一份标签。
  const rename = new Map<string, string>();
  for (const e of cleanConverted) if (e.type === "text" && e.containerId && pendingIds.has(e.containerId)) rename.set(e.id, `${e.containerId}-label`);
  for (const e of cleanConverted) {
    if (rename.has(e.id)) e.id = rename.get(e.id)!;
    if (Array.isArray(e.boundElements)) e.boundElements = e.boundElements.map((b: any) => (rename.has(b.id) ? { ...b, id: rename.get(b.id) } : b));
  }
  const convById = new Map(cleanConverted.map((e) => [e.id, e]));
  const boundTextByContainer = new Map<string, El[]>();
  for (const e of cleanConverted) {
    if (e.type === "text" && e.containerId) {
      const arr = boundTextByContainer.get(e.containerId) ?? [];
      arr.push(e);
      boundTextByContainer.set(e.containerId, arr);
    }
  }
  const partById = new Map(restoredParts.map((e) => [e.id, e]));
  const made: El[] = [];
  const emitted = new Set<string>();
  for (const p of pending) {
    const part = partById.get(p.id);
    if (part && !emitted.has(part.id)) {
      emitted.add(part.id);
      made.push(part);
      continue;
    }
    const c = convById.get(p.id);
    if (c && !emitted.has(c.id)) {
      emitted.add(c.id);
      made.push(c);
      for (const t of boundTextByContainer.get(c.id) ?? []) {
        if (!emitted.has(t.id)) {
          emitted.add(t.id);
          made.push(t);
        }
      }
    }
  }
  for (const e of cleanConverted) {
    if (!emitted.has(e.id)) {
      emitted.add(e.id);
      made.push(e);
    }
  }
  const madeById = new Map(made.map((e) => [e.id, e]));
  const touchedById = new Map<string, El>();
  for (const { arrow, end, target } of outside) {
    const a = madeById.get(arrow);
    if (!a) continue;
    a[end === "start" ? "startBinding" : "endBinding"] = { elementId: target, focus: 0, gap: 8 };
    // 目标也在这一批里（图片、公式……）：直接改刚画好的那个。
    const sibling = madeById.get(target);
    if (sibling) {
      const bound = [...(sibling.boundElements ?? [])];
      if (!bound.some((b: any) => b.id === arrow)) bound.push({ type: "arrow", id: arrow });
      sibling.boundElements = bound;
      continue;
    }
    if (!byId.has(target)) continue;
    const t = touchedById.get(target) ?? { ...byId.get(target)! };
    const bound = [...(t.boundElements ?? [])];
    if (!bound.some((b: any) => b.id === arrow)) bound.push({ type: "arrow", id: arrow });
    touchedById.set(target, { ...t, boundElements: bound });
  }
  const touched = [...touchedById.values()].map((e) => ({
    ...e,
    version: e.version + 1,
    versionNonce: Math.floor(Math.random() * 2 ** 31),
    updated: Date.now(),
  }));
  return { made, touched, files };
}

/** 按 id 合成一份：后面的盖前面的。同一个数组里有重复 id 时 restoreElements 会给后一个换新 id。 */
function byIdLast(...lists: readonly El[][]): El[] {
  const map = new Map<string, El>();
  for (const list of lists) for (const e of list) map.set(e.id, e);
  return [...map.values()];
}

function label(e: El, all: readonly El[]): string {
  if (e.type === "text") return e.text ?? "";
  const t = all.find((x) => !x.isDeleted && x.containerId === e.id);
  return t?.text ?? "";
}

/** 给模型看的一句：类型、id、标签，外加位置尺寸（模型据此知道用户画在哪、多大）。 */
function describe(e: El, all: readonly El[]): string {
  const stampId = typeof e.customData?.dockStamp === "string" ? e.customData.dockStamp : null;
  const stampLabel = typeof e.customData?.dockStampLabel === "string" ? e.customData.dockStampLabel : "";
  const card = cardInfo(e);
  const l = card ? card.title : stampId ? stampLabel : label(e, all);
  const r = Math.round;
  // 卡片照 canvas_read 的说法叫 html（模型认的是这个），不是 Excalidraw 的 embeddable。
  const kind = card ? "html" : stampId ? `stamp[${stampId}]` : e.type;
  return `${kind} ${e.id}${l ? `「${l.slice(0, 40)}」` : ""} (${r(e.x)},${r(e.y)}) ${r(Math.abs(e.width))}×${r(Math.abs(e.height))}`;
}

/** 提取要跨会话持久化的画布偏好（不包含 scroll/zoom/selected，避免干扰用户视角）。 */
function pickAppPrefs(s: Record<string, any> | undefined | null): Record<string, any> {
  if (!s || typeof s !== "object") return {};
  const out: Record<string, any> = {};
  if (typeof s.viewBackgroundColor === "string") out.viewBackgroundColor = s.viewBackgroundColor;
  if (s.theme === "dark" || s.theme === "light") out.theme = s.theme;
  if (typeof s.gridSize === "number" || s.gridSize === null) out.gridSize = s.gridSize;
  if (typeof s.gridModeEnabled === "boolean") out.gridModeEnabled = s.gridModeEnabled;
  if (typeof s.objectsSnapModeEnabled === "boolean") out.objectsSnapModeEnabled = s.objectsSnapModeEnabled;
  return out;
}

interface HudState {
  t: number;
  duration: number;
  caption: string | null;
  cues: ActiveCue[];
  step: number;
  /** 停着等配音合成。 */
  waiting: boolean;
  cam: { scrollX: number; scrollY: number; zoom: number };
}

/** 每帧都变的东西（时间、字幕、提示）放这里：只让 PlaybackHud 重渲染，不动 Excalidraw。 */
function createHud() {
  let state: HudState = { t: 0, duration: 0, caption: null, cues: [], step: -1, waiting: false, cam: { scrollX: 0, scrollY: 0, zoom: 1 } };
  const listeners = new Set<() => void>();
  return {
    get: () => state,
    set(patch: Partial<HudState>) {
      state = { ...state, ...patch };
      for (const l of listeners) l();
    },
    subscribe(l: () => void) {
      listeners.add(l);
      return () => {
        listeners.delete(l);
      };
    },
  };
}

type Hud = ReturnType<typeof createHud>;

function PlaybackHud(props: {
  hud: Hud;
  mode: PlayMode | "live";
  items: { say: string; active?: boolean }[];
  liveIndex: number;
  speed: number;
  voice: boolean | null;
  dub: string | null;
  exporting: number | string | null;
  collapsed: boolean;
  hasReplayable: boolean;
  hasSidebar: boolean;
  onToggleCollapse: () => void;
  onSelectStep: (i: number) => void;
  onPlayPause: () => void;
  onSeek: (t: number) => void;
  onReplay: () => void;
  onFinish: () => void;
  onSpeed: () => void;
  onVoice: () => void;
  onExport: () => void;
}) {
  const st = useSyncExternalStore(props.hud.subscribe, props.hud.get);
  const { cam } = st;
  const toScreen = (p: { x: number; y: number }) => ({ x: (p.x + cam.scrollX) * cam.zoom, y: (p.y + cam.scrollY) * cam.zoom });
  const live = props.mode === "live";
  return (
    <>
      {(props.mode === "playing" || props.mode === "paused") && <DirectorOverlay cues={st.cues} toScreen={toScreen} zoom={cam.zoom} />}
      <StepsPanel
        mode={props.mode}
        items={props.items}
        activeIndex={live ? props.liveIndex : props.mode === "idle" ? props.items.length - 1 : st.step}
        caption={st.caption}
        t={st.t}
        duration={st.duration}
        speed={props.speed}
        voice={props.voice}
        dub={props.dub}
        waiting={st.waiting}
        exporting={props.exporting}
        collapsed={props.collapsed}
        hasReplayable={props.hasReplayable}
        hasSidebar={props.hasSidebar}
        onToggleCollapse={props.onToggleCollapse}
        onSelectStep={props.onSelectStep}
        onPlayPause={props.onPlayPause}
        onSeek={props.onSeek}
        onReplay={props.onReplay}
        onFinish={props.onFinish}
        onSpeed={props.onSpeed}
        onVoice={props.onVoice}
        onExport={props.onExport}
      />
    </>
  );
}

function Board() {
  const api = useRef<Api | null>(null);
  const [ctx, setCtx] = useState<McpUiHostContext | undefined>(undefined);
  const [connected, setConnected] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [boardTheme, setBoardTheme] = useState<"light" | "dark">("light");
  const [hasRightSidebar, setHasRightSidebar] = useState(false);
  const [pages, setPages] = useState<PageMeta[]>([{ id: "main", title: "画布 1" }]);
  const [activePageId, setActivePageId] = useState("main");
  const [pageBusy, setPageBusy] = useState(false);
  const [liveSteps, setLiveSteps] = useState<LiveStepPreview[]>([]);
  const [replayRun, setReplayRun] = useState<TraceStep[]>([]);
  const [playMode, setPlayMode] = useState<PlayMode>("idle");
  const [stepsCollapsed, setStepsCollapsed] = useState(true);
  const [speed, setSpeed] = useState<number>(1);
  const [voiceOn, setVoiceOn] = useState(false);
  const [exporting, setExporting] = useState<number | string | null>(null);
  /** 配音的音色；null = 没配语音服务。 */
  const [dub, setDub] = useState<string | null>(null);
  const [initial, setInitial] = useState<{ elements: El[]; appState: Record<string, any>; files: Record<string, any> } | null>(null);
  const [apiReady, setApiReady] = useState(false);
  const boardEl = useRef<HTMLDivElement>(null);
  const rev = useRef(0);
  const currentPage = useRef("main");
  const pagesRef = useRef<PageMeta[]>([{ id: "main", title: "画布 1" }]);
  const manifestRev = useRef(0);
  const latestScene = useRef<Scene | null>(null);
  const playedRunId = useRef<string | null>(null);
  const playModeRef = useRef<PlayMode>("idle");
  /** 当前回放的时间轴与按视口解好的镜头。 */
  const timelineRef = useRef<Timeline | null>(null);
  const camSegs = useRef<CamSeg[]>([]);
  const clock = useRef({ t: 0, last: 0, raf: 0, hold: 0 });
  const speedRef = useRef(1);
  const voiceOnRef = useRef(false);
  const dubRef = useRef<string | null>(null);
  /** 地址 + 模型 + 音色的摘要：变了，之前合成的就不能用。 */
  const dubId = useRef("");
  /** 配音到了 / 出错了：交给下面的 onNarration（它要用到后面定义的东西）。 */
  const onNarration = useRef<() => void>(() => {});
  const narration = useRef<Narration>(null as never);
  narration.current ??= new Narration(fetchClip, () => onNarration.current());
  const voice = useRef<Voice>(null as never);
  voice.current ??= new Voice((text) => (dubRef.current ? narration.current.get(text) : undefined));
  /** 时间轴是从哪次施工建的、镜头从哪起步：配音到了要照样重建。 */
  const timelineRun = useRef<TraceStep[]>([]);
  const startCam = useRef<Cam | undefined>(undefined);
  /** 骨架画成元素的结果按那一拍记住：重建时间轴时画面一模一样，也不用再排一遍。 */
  const drawn = useRef(new WeakMap<object, El[]>());
  const spokenStep = useRef(-1);
  const hud = useRef(createHud());
  const pendingPlayback = useRef<TraceStep[] | null>(null);
  const userTouchedCanvas = useRef(false);
  const synced = useRef(new Map<string, number>());
  const syncedFiles = useRef(new Set<string>());
  /** 上次存回去的数组顺序（= 渲染顺序 = z 序）。变了才把 order 传给服务端。 */
  const syncedOrder = useRef<string[]>([]);
  /** 上次存回去的画布偏好 JSON（用于捕获背景色/主题/网格/吸附改动）。 */
  const syncedPrefs = useRef<string>("");
  const applying = useRef(false);
  const saveTimer = useRef<number | null>(null);
  const contextTimer = useRef<number | null>(null);
  const lastSelection = useRef("");
  const recent = useRef<string[]>([]);
  const inline = isReadOnlyPreview(ctx);
  const isInline = () => isReadOnlyPreview(app.getHostContext());
  const refreshing = useRef<Promise<void>>(Promise.resolve());

  const remember = (elements: readonly El[]) => {
    for (const e of elements) synced.current.set(e.id, e.version);
  };

  /** 把用户改的、变了版本的元素存回去；带上刚画好的骨架 id。 */
  const save = useCallback(async (consumed: string[] = [], extra: El[] = [], targetPage?: string) => {
    const a = api.current;
    // 内联（Gen UI）只看不改：存回去的只有面板里那一份，免得两个界面各存一遍。
    if (!a || isInline()) return;
    const pageId = targetPage ?? currentPage.current;
    // Agent 还在写时的草稿不存。
    const all = a.getSceneElementsIncludingDeleted().filter((e) => !isLive(e));
    const changed = [...all.filter((e) => synced.current.get(e.id) !== e.version), ...extra];
    // 顺序变了才带 order：服务端按它重排数组（z 序）。没变就别带，免得盖掉服务端刚排好的。
    const order = all.filter((e) => !e.isDeleted).map((e) => e.id);
    const orderChanged = order.join(",") !== syncedOrder.current.join(",");
    const files = a.getFiles();
    const newFiles = Object.fromEntries(Object.entries(files).filter(([id]) => !syncedFiles.current.has(id)));
    const prefs = pickAppPrefs(a.getAppState());
    const prefsJson = JSON.stringify(prefs);
    const prefsChanged = prefsJson !== syncedPrefs.current;
    if (changed.length === 0 && consumed.length === 0 && Object.keys(newFiles).length === 0 && !orderChanged && !prefsChanged) return;
    const r = await tool("canvas_save", {
      page: pageId,
      elements: changed,
      consumed,
      appState: prefs,
      files: newFiles,
      ...(orderChanged ? { order } : {}),
    });
    if (pageId !== currentPage.current) return;
    if (orderChanged) syncedOrder.current = order;
    syncedPrefs.current = prefsJson;
    remember(changed);
    for (const id of Object.keys(newFiles)) syncedFiles.current.add(id);
    if (typeof r.rev === "number") rev.current = r.rev;
    if (typeof r.manifestRev === "number") manifestRev.current = r.manifestRev;
    if (consumed.length === 0) {
      recent.current = [
        ...new Set([
          ...changed
            .filter((e) => !e.containerId && !e.customData?.dockStampPart)
            .map((e) => (e.isDeleted ? `删除 ${e.customData?.dockStamp ? `stamp[${e.customData.dockStamp}]` : e.type} ${e.id}` : describe(e, all))),
          ...recent.current,
        ]),
      ].slice(0, 12);
      scheduleContext();
    }
  }, []);

  /** 交给模型：当前看着哪一页、有什么、用户刚改了什么、选中了什么。只留最新一份（宿主覆盖）。 */
  const scheduleContext = useCallback((immediate = false) => {
    if (contextTimer.current) window.clearTimeout(contextTimer.current);
    const send = () => {
      contextTimer.current = null;
      const a = api.current;
      if (!a) return;
      const all = a.getSceneElementsIncludingDeleted().filter((e) => !isLive(e));
      const live = all.filter((e) => !e.isDeleted && !e.containerId && !e.customData?.dockStampPart);
      const selected = Object.keys(a.getAppState().selectedElementIds ?? {})
        .map((id) => all.find((e) => e.id === id))
        .filter((e): e is El => !!e && !e.isDeleted && !e.containerId && !e.customData?.dockStampPart);
      const allPages = pagesRef.current;
      const curMeta = allPages.find((p) => p.id === currentPage.current);
      const pageTitle = curMeta?.title ?? currentPage.current;
      const lines = [`当前画布页面「${pageTitle}」(id=${currentPage.current}，第 ${rev.current} 版)，${live.length} 个图形。`];
      if (allPages.length > 1) {
        lines.push(`所有页面：${allPages.map((p) => `${p.title}(${p.id})`).join("、")}。`);
      }
      if (recent.current.length) lines.push(`用户刚在该页改了：${recent.current.join("；")}。`);
      // HTML 卡片：报错、被沙箱拦下的资源、用户在页面里改了数据。
      const cardLines = cards.contextLines((card) => {
        const el = live.find((e) => cardInfo(e)?.id === card);
        return el ? { element: el.id, title: cardInfo(el)!.title || "卡片" } : null;
      });
      lines.push(...cardLines);
      lines.push(selected.length ? `用户当前选中：${selected.map((e) => describe(e, all)).join("；")}。` : "用户当前没有选中图形。");
      if (isInline() || !app.getHostCapabilities()?.updateModelContext) return;
      void app.updateModelContext({
        content: [{ type: "text", text: lines.join("\n") }],
        structuredContent: {
          page: currentPage.current,
          pageTitle,
          pages: allPages,
          rev: rev.current,
          selected: selected.map((e) => e.id),
          recent: recent.current,
          cards: cardLines,
        },
      });
    };
    if (immediate) send();
    else contextTimer.current = window.setTimeout(send, 1200);
  }, []);

  /**
   * 重载服务器上的场景并合并进画布（Agent 改过、别的会话改过）。一个接一个跑：轮询和 tool-result 会撞。
   * `dropLive`：这次调用的结果到了，草稿和真的同一帧换掉。
   */
  const refresh = useCallback((force = false, dropLive = false) => {
    const next = refreshing.current.then(() => reload(force, dropLive));
    refreshing.current = next.catch(() => {});
    return next;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const applySceneSnapshot = useCallback(async (r: Scene, dropLive = false) => {
    const a = api.current;
    if (!a) return;
    const followed = dropLive && a.getSceneElementsIncludingDeleted().some(isLive);
    const local = a.getSceneElementsIncludingDeleted().filter((e) => !(dropLive && isLive(e)));
    const remote = r.elements ?? [];
    const { made, touched, files: madeFiles } = materialize(r.pending ?? [], [...local, ...remote]);
    if (madeFiles.length) a.addFiles(madeFiles);
    const incoming = restoreElements(byIdLast(remote, touched, made) as never, null, { refreshDimensions: true, repairBindings: true }) as unknown as El[];
    const merged = reconcileElements(local as never, incoming as never, a.getAppState() as never) as unknown as El[];
    merged.splice(0, merged.length, ...sortByRemoteOrder(merged, (r.elements ?? []).map((e: El) => e.id)));
    applying.current = true;
    const remotePrefs = pickAppPrefs(r.appState);
    if (remotePrefs.theme === "dark" || remotePrefs.theme === "light") setBoardTheme(remotePrefs.theme);
    a.updateScene({
      elements: merged,
      ...(Object.keys(remotePrefs).length ? { appState: remotePrefs } : {}),
      captureUpdate: CaptureUpdateAction.NEVER,
    });
    if (r.files) a.addFiles(Object.values(r.files));
    applying.current = false;
    rev.current = r.rev;
    remember(remote);
    syncedOrder.current = merged.filter((e) => !e.isDeleted).map((e) => e.id);
    if (Object.keys(remotePrefs).length) syncedPrefs.current = JSON.stringify(pickAppPrefs(a.getAppState()));
    for (const id of Object.keys(r.files ?? {})) syncedFiles.current.add(id);
    if (made.length || touched.length) {
      await save(r.pending.map((p) => p.id));
      if (made.length && !followed) a.scrollToContent(undefined, { fitToContent: true, animate: true });
      else if (made.length && !inView(a, made)) {
        const zoom = (a.getAppState().zoom?.value as number | undefined) ?? 1;
        a.scrollToContent(made as never, { fitToContent: true, viewportZoomFactor: 0.95, canvasOffsets: VIEW_PAD, maxZoom: zoom, animate: true });
      }
    }
  }, [save]);

  // ---- 施工回放（timeline.ts 逐帧算画面；字幕 / 提示走 hud，不让整个 Board 每帧重渲染）----

  /** 回放用的骨架转换：顺带把公式图片交给画布。 */
  const materializeForTimeline = useCallback((pending: Record<string, any>[], existing: readonly Record<string, any>[]): El[] => {
    const known = drawn.current.get(pending);
    if (known) return known;
    const { made, touched, files } = materialize(pending, existing as readonly El[]);
    if (files.length) api.current?.addFiles(files);
    const els =
      made.length || touched.length
        ? (restoreElements([...touched, ...made] as never, null, { refreshDimensions: true, repairBindings: false }) as unknown as El[])
        : [];
    drawn.current.set(pending, els);
    return els;
  }, []);

  /** 建时间轴并设成当前的。开着配音时，已经合成好的句子按真实长度排。 */
  const setTimeline = (run: TraceStep[]): Timeline => {
    const tl = buildTimeline(run, materializeForTimeline, {
      seconds: (s) => (voiceOnRef.current && dubRef.current ? narration.current.get(s)?.seconds : undefined),
    });
    timelineRun.current = run;
    timelineRef.current = tl;
    hud.current.set({ duration: tl.duration });
    return tl;
  };

  const frameCamera = (tl: Timeline) => {
    startCam.current = currentCam();
    camSegs.current = resolveCamera(tl, viewport(), startCam.current);
  };

  /** 句子的长度变了（配音到了、开关朗读）：时间轴重排，停在同一步的同一处。 */
  const retime = () => {
    const old = timelineRef.current;
    if (!old) return;
    const tl = setTimeline(timelineRun.current);
    const c = clock.current;
    c.t = remapTime(old, tl, c.t);
    camSegs.current = resolveCamera(tl, viewport(), startCam.current);
    if (playModeRef.current === "paused") renderAt(c.t);
  };

  /** 从第 k 步起的句子先合成，前面的不急。 */
  const wantFrom = (k: number) => {
    if (!voiceOnRef.current || !dubRef.current) return;
    narration.current.want(spokenLines(timelineRun.current, k));
  };

  onNarration.current = () => {
    if (!voiceOnRef.current) return;
    const why = narration.current.error;
    if (why) setError(`配音没合成，${voiceSupported() ? "先用系统语音" : "先不出声"}：${why}`);
    retime();
  };

  /** 问服务器配了语音没有（config.toml 改了不用重启）。回 `[tts]` 写错的原因；没写错（或没配）回 null。 */
  const refreshDub = async (): Promise<string | null> => {
    let now: string | null = null;
    let id = "";
    let wrong: string | null = null;
    try {
      const r = await tool("canvas_speech");
      if (r.enabled === true) {
        now = `${r.voice ?? ""} · ${r.model ?? ""}`;
        id = String(r.id ?? now);
      } else if (typeof r.error === "string") wrong = r.error;
    } catch (e) {
      // 旧的服务器没有这个工具：当没配。
      console.warn("配音不可用", e);
    }
    if (id !== dubId.current) narration.current.reset();
    dubId.current = id;
    dubRef.current = now;
    setDub(now);
    return wrong;
  };

  /** 画布的可视区（扣掉工具条和字幕）。 */
  const viewport = (): Viewport => {
    const s = api.current?.getAppState() ?? {};
    return {
      width: typeof s.width === "number" ? s.width : window.innerWidth,
      height: typeof s.height === "number" ? s.height : window.innerHeight,
      pad: { ...VIEW_PAD, bottom: VIEW_PAD.bottom + 36 },
    };
  };

  const currentCam = (): Cam | undefined => {
    const s = api.current?.getAppState();
    if (!s) return undefined;
    const z = typeof s.zoom?.value === "number" ? s.zoom.value : 1;
    return { cx: s.width / (2 * z) - (s.scrollX ?? 0), cy: s.height / (2 * z) - (s.scrollY ?? 0), zoom: z };
  };

  const renderAt = (t: number) => {
    const a = api.current;
    const tl = timelineRef.current;
    if (!a || !tl) return;
    const frame = tl.frameAt(t);
    const cam = cameraAt(camSegs.current, t);
    const view = viewport();
    const appState = camToAppState(cam, view);
    applying.current = true;
    a.updateScene({ elements: frame.elements, appState, captureUpdate: CaptureUpdateAction.NEVER });
    applying.current = false;
    hud.current.set({ t, caption: frame.caption, cues: frame.cues, step: frame.step, cam: { scrollX: appState.scrollX, scrollY: appState.scrollY, zoom: cam.zoom } });
  };

  const stopClock = () => {
    if (clock.current.raf) window.cancelAnimationFrame(clock.current.raf);
    clock.current.raf = 0;
    voice.current.cancel();
    spokenStep.current = -1;
    if (hud.current.get().waiting) hud.current.set({ waiting: false });
  };

  const setMode = (m: PlayMode) => {
    playModeRef.current = m;
    setPlayMode(m);
  };

  /** 读第 k 步还没读的句子（从时刻 t 起）。 */
  const speakFrom = (k: number, t: number) => {
    const tl = timelineRef.current;
    const step = tl?.steps[k];
    if (!step) return;
    const lines = step.sentences.filter((s) => s.t1 > t + 0.05).map((s) => s.text);
    const first = step.sentences.find((s) => s.t1 > t + 0.05);
    // 刚开头一点点就从头念，不吞第一个字；画面在这一步末尾等声音，补得回来。
    const into = first ? t - first.t0 : 0;
    voice.current.speak(k, lines, speedRef.current, () => {}, into > 0.5 ? into : 0);
  };

  /** 第 k 步的配音还在合成。 */
  const dubPending = (k: number) =>
    !!dubRef.current && !!timelineRef.current?.steps[k]?.sentences.some((s) => !narration.current.settled(s.text));

  const tick = (now: number) => {
    const c = clock.current;
    const tl = timelineRef.current;
    if (!tl || playModeRef.current !== "playing") return;
    const dt = Math.min(0.1, Math.max(0, (now - c.last) / 1000));
    c.last = now;
    let t = c.t + dt * speedRef.current;
    if (voiceOnRef.current) {
      const k = stepAt(tl, c.t);
      // 画面等声音：这一步的话还没读完，停在这一步的末尾（最多等 8 秒，读不出来也别卡死）。
      if (k >= 0 && voice.current.speaking === k && t >= tl.steps[k].end) {
        c.hold += dt;
        if (c.hold < 8) t = tl.steps[k].end;
      } else c.hold = 0;
      const k2 = stepAt(tl, t);
      if (k2 >= 0 && k2 !== spokenStep.current) {
        const waiting = dubPending(k2);
        if (waiting) {
          // 这一步的配音还没好：停在它开头等。
          t = k2 === k ? c.t : tl.steps[k2].start;
        } else {
          spokenStep.current = k2;
          speakFrom(k2, t);
        }
        if (hud.current.get().waiting !== waiting) hud.current.set({ waiting });
      }
    }
    c.t = t;
    renderAt(t);
    if (t >= tl.duration) {
      void finishPlayback();
      return;
    }
    c.raf = window.requestAnimationFrame(tick);
  };

  const play = (from?: number) => {
    const tl = timelineRef.current;
    if (!tl) return;
    stopClock();
    const c = clock.current;
    c.t = Math.max(0, Math.min(tl.duration - 0.01, from ?? c.t));
    c.last = performance.now();
    c.hold = 0;
    userTouchedCanvas.current = false;
    setMode("playing");
    setStepsCollapsed(false);
    renderAt(c.t);
    wantFrom(stepAt(tl, c.t));
    c.raf = window.requestAnimationFrame(tick);
  };

  const pause = () => {
    if (playModeRef.current !== "playing") return;
    stopClock();
    setMode("paused");
  };

  const seek = (t: number) => {
    const tl = timelineRef.current;
    if (!tl) return;
    const c = clock.current;
    c.t = Math.max(0, Math.min(tl.duration, t));
    voice.current.cancel();
    spokenStep.current = -1;
    renderAt(c.t);
    wantFrom(stepAt(tl, c.t));
  };

  /** 回到真正的画布（服务器上最新的场景），能编辑。 */
  const finishPlayback = useCallback(async () => {
    stopClock();
    setMode("idle");
    userTouchedCanvas.current = false;
    setStepsCollapsed(true);
    hud.current.set({ t: timelineRef.current?.duration ?? 0, caption: null, cues: [], step: -1 });
    const a = api.current;
    const latest = latestScene.current;
    if (a && latest) {
      // 回放时画布上是补间出来的半成品（版本号和终态一样）：先清掉，免得合并时半成品赢。
      applying.current = true;
      a.updateScene({ elements: [], captureUpdate: CaptureUpdateAction.NEVER });
      applying.current = false;
      await applySceneSnapshot(latest, false).catch((e) => {
        console.error("回到画布失败", e);
        setError(`回到画布失败：${String(e?.message ?? e)}`);
      });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [applySceneSnapshot]);

  /** 开始放一次施工：从施工前的画面起，镜头从现在的位置起。 */
  const startRun = async (run: TraceStep[], from = 0) => {
    const a = api.current;
    if (!a || !run.length) return;
    // 用户手上还没存的改动先存掉：回放会整个替换画布。
    if (saveTimer.current) {
      window.clearTimeout(saveTimer.current);
      saveTimer.current = null;
      if (playModeRef.current === "idle") await save().catch(() => {});
    }
    const files = latestScene.current?.files;
    if (files) a.addFiles(Object.values(files));
    frameCamera(setTimeline(run));
    setReplayRun(run);
    agentFramed.current = true;
    play(from);
  };

  /** 只有记录、还没建时间轴（重播 / 点步骤 / 导出）。 */
  const ensureTimeline = (): Timeline | null => {
    if (timelineRef.current) return timelineRef.current;
    if (!replayRunRef.current.length) return null;
    const tl = setTimeline(replayRunRef.current);
    frameCamera(tl);
    return tl;
  };

  const replayRunRef = useRef<TraceStep[]>([]);
  useEffect(() => {
    replayRunRef.current = replayRun;
  }, [replayRun]);

  const onSelectStep = (idx: number) => {
    const tl = ensureTimeline();
    if (!tl) return;
    const start = tl.steps[idx]?.start ?? 0;
    if (playModeRef.current === "idle") {
      frameCamera(tl);
      play(start);
    } else {
      seek(start);
    }
  };

  const onPlayPause = () => {
    if (playModeRef.current === "playing") pause();
    else if (playModeRef.current === "paused") play();
  };

  const onReplay = () => {
    const tl = ensureTimeline();
    if (!tl) return;
    frameCamera(tl);
    play(0);
  };

  const onSpeed = () => {
    const i = SPEEDS.indexOf(speedRef.current as (typeof SPEEDS)[number]);
    const next = SPEEDS[(i + 1) % SPEEDS.length];
    speedRef.current = next;
    setSpeed(next);
    voice.current.setRate(next);
  };

  const onVoice = async () => {
    const next = !voiceOnRef.current;
    voiceOnRef.current = next;
    setVoiceOn(next);
    voice.current.cancel();
    if (next) {
      // 得在这次点击里同步放一下，后面脚本才放得出声音。
      voice.current.unlock();
      narration.current.retry();
      setError(null);
      const wrong = await refreshDub();
      if (!voiceOnRef.current) return;
      if (wrong) setError(`配音没开，${voiceSupported() ? "先用系统语音" : "先不出声"}：${wrong}`);
    }
    spokenStep.current = -1;
    hud.current.set({ waiting: false });
    retime();
    if (timelineRef.current) wantFrom(stepAt(timelineRef.current, clock.current.t));
  };

  /** 导出 MP4：本机逐帧渲染、编码，再交给宿主保存（ui/download-file），宿主不支持就走浏览器下载。 */
  const onExport = async () => {
    const a = api.current;
    if (!a || !ensureTimeline() || exporting !== null) return;
    if (playModeRef.current === "playing") pause();
    setExporting(0);
    setError(null);
    try {
      const run = timelineRun.current;
      const lines = spokenLines(run);
      // 配了语音服务就带配音导出：先把每一句备齐，画面按真实长度排。缺一句都不带，免得念一半没声了。
      const wrong = await refreshDub();
      // 本来就没有要念的话：没声音是应该的，不用说明。
      let why = lines.length ? wrong : null;
      if (dubRef.current && lines.length) {
        const total = new Set(lines).size;
        narration.current.retry();
        await narration.current.all(lines, (n) => setExporting(`配音 ${n}/${total}`));
        why = narration.current.error;
      }
      const dubbed = !!dubRef.current && lines.length > 0 && !why;
      const tl = buildTimeline(run, materializeForTimeline, dubbed ? { seconds: (s) => narration.current.get(s)?.seconds } : {});
      const audio = dubbed ? tl.steps.flatMap((s) => s.sentences.map((q) => ({ t: q.t0, bytes: clipBytes(narration.current.get(q.text)!) }))) : [];
      const s = a.getAppState();
      // HTML 卡片：开始前各截一张，每帧画成图片。
      const shots = await cardShots(a.getSceneElementsIncludingDeleted());
      const { blob, muted } = await exportVideo({
        timeline: tl,
        audio,
        files: { ...a.getFiles(), ...shots.files },
        mapElements: (els) => swapCards(els, shots),
        background: typeof s.viewBackgroundColor === "string" ? s.viewBackgroundColor : "#ffffff",
        dark: s.theme === "dark",
        onProgress: (p) => setExporting(p),
      });
      const stamp = new Date().toISOString().slice(0, 16).replace(/[-:T]/g, "");
      const name = `canvas-${stamp}.mp4`;
      if (app.getHostCapabilities()?.downloadFile) {
        const r = await app.downloadFile({
          contents: [{ type: "resource", resource: { uri: `file:///${name}`, mimeType: "video/mp4", blob: await blobToBase64(blob) } }],
        });
        if (r.isError) throw new Error("没有保存：宿主拒绝了，或者取消了");
      } else {
        const url = URL.createObjectURL(blob);
        const link = document.createElement("a");
        link.href = url;
        link.download = name;
        link.click();
        window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
      }
      if (why) setError(`配音没合成，导出的视频没有声音：${why}`);
      else if (muted) setError("导出的视频没有声音：这个环境编不了音频，换个浏览器 / 宿主再试");
    } catch (e) {
      if ((e as Error)?.name !== "AbortError") setError(`导出视频失败：${String((e as Error)?.message ?? e)}`);
    } finally {
      setExporting(null);
    }
  };

  const reload = async (force: boolean, dropLive = false) => {
    const a = api.current;
    if (!a) return;
    const r = (await tool(
      "canvas_load",
      force ? {} : { sinceRev: rev.current, sincePage: currentPage.current, sinceManifestRev: manifestRev.current },
    )) as Scene & { unchanged?: boolean };
    if (Array.isArray(r.pages) && r.pages.length) {
      pagesRef.current = r.pages;
      setPages(r.pages);
    }
    if (typeof r.manifestRev === "number") manifestRev.current = r.manifestRev;
    if (r.unchanged) return;
    latestScene.current = r;
    const loadedPage = r.page ?? r.activePage ?? "main";
    const pageChanged = loadedPage !== currentPage.current;

    if (pageChanged) {
      // 切页前若有旧页未提交修改，先用旧页 id 冲刷落盘再替换画布。
      if (saveTimer.current) {
        window.clearTimeout(saveTimer.current);
        saveTimer.current = null;
        if (playModeRef.current === "idle") {
          await save([], [], currentPage.current).catch(() => {});
        }
      }
      stopClock();
      setMode("idle");
      timelineRef.current = null;
      hud.current.set({ caption: null, cues: [], step: -1 });
      setLiveSteps([]);
      currentPage.current = loadedPage;
      setActivePageId(loadedPage);
      synced.current.clear();
      syncedFiles.current.clear();
      recent.current = [];
      lastSelection.current = "";

      setReplayRun(latestRun(r.trace));

      const remotePrefs = pickAppPrefs(r.appState);
      if (remotePrefs.theme === "dark" || remotePrefs.theme === "light") setBoardTheme(remotePrefs.theme);
      const fresh = freshRun(r.trace, r.rev);
      if (fresh && fresh.length > 0 && (r.pending?.length ?? 0) > 0 && playedRunId.current !== fresh[0].runId) {
        playedRunId.current = fresh[0].runId;
        rev.current = r.rev;
        a.history?.clear();
        await startRun(fresh);
        return;
      }
      const remote = r.elements ?? [];
      const { made, touched, files: madeFiles } = materialize(r.pending ?? [], remote);
      if (madeFiles.length) a.addFiles(madeFiles);
      const nextEls = restoreElements(byIdLast(remote, touched, made) as never, null, {
        refreshDimensions: true,
        repairBindings: true,
      }) as unknown as El[];
      applying.current = true;
      a.updateScene({
        elements: nextEls,
        appState: {
          viewBackgroundColor: remotePrefs.viewBackgroundColor ?? "#ffffff",
          gridSize: remotePrefs.gridSize ?? 20,
          gridModeEnabled: remotePrefs.gridModeEnabled ?? false,
          objectsSnapModeEnabled: remotePrefs.objectsSnapModeEnabled ?? false,
          ...(remotePrefs.theme ? { theme: remotePrefs.theme } : {}),
          selectedElementIds: {},
        },
        captureUpdate: CaptureUpdateAction.NEVER,
      });
      if (r.files) a.addFiles(Object.values(r.files));
      a.history?.clear();
      applying.current = false;
      rev.current = r.rev;
      remember(remote);
      syncedOrder.current = nextEls.filter((e) => !e.isDeleted).map((e) => e.id);
      for (const id of Object.keys(r.files ?? {})) syncedFiles.current.add(id);
      syncedPrefs.current = JSON.stringify(pickAppPrefs(a.getAppState()));
      if (made.length || touched.length) {
        await save(r.pending.map((p) => p.id), [], loadedPage);
      }
      if (nextEls.length) a.scrollToContent(undefined, { fitToContent: true });
      scheduleContext(true);
      return;
    }

    const run = latestRun(r.trace);
    const fresh = freshRun(r.trace, r.rev);
    if (fresh && fresh.length > 0 && playedRunId.current !== fresh[0].runId) {
      playedRunId.current = fresh[0].runId;
      rev.current = r.rev;
      setLiveSteps([]);
      await startRun(fresh);
      return;
    }
    if (run[0]?.runId !== replayRunRef.current[0]?.runId) {
      setReplayRun(run);
      timelineRef.current = null;
    }
    if (playModeRef.current !== "idle") {
      // 回放时别的会话改了画布：停下，直接显示最新的。
      stopClock();
      setMode("idle");
      hud.current.set({ caption: null, cues: [], step: -1 });
      applying.current = true;
      a.updateScene({ elements: [], captureUpdate: CaptureUpdateAction.NEVER });
      applying.current = false;
    }
    await applySceneSnapshot(r, dropLive);
  };

  // ---- Agent 还在写参数时的预览（live.ts） ----

  const agentPointer = useRef<{ x: number; y: number } | null>(null);
  const cursorTimer = useRef<number | null>(null);
  /** 这次调用镜头已经对准过 Agent 画的地方（调用结束清掉）。 */
  const liveFramed = useRef(false);
  /** 镜头被 Agent 动过：面板刚打开时那次「缩放到全图」别再盖掉它。 */
  const agentFramed = useRef(false);
  /** 画布还没挂上时来的预览 / 结果：挂上后补上（面板是被这次调用打开的，第一段往往就在这时到）。 */
  const pendingLive = useRef<{ args: Record<string, unknown>; final: boolean } | null>(null);
  const resultBeforeMount = useRef(false);

  /** 画布上的 Agent：光标停在它正在画 / 改的地方，要动的图形高亮成它选中的样子。 */
  const agent = (targets: string[]) =>
    new Map([
      [
        AGENT,
        {
          id: AGENT_ID,
          username: "Agent",
          color: AGENT_COLOR,
          ...(agentPointer.current ? { pointer: { ...agentPointer.current, tool: "pointer" as const } } : {}),
          selectedElementIds: Object.fromEntries(targets.map((id) => [id, true])),
        },
      ],
    ]);

  const showLive = (args: Record<string, unknown>, final: boolean) => {
    const a = api.current;
    if (!a) {
      pendingLive.current = { args, final };
      return;
    }
    if (cursorTimer.current) window.clearTimeout(cursorTimer.current);
    cursorTimer.current = null;
    const all = a.getSceneElementsIncludingDeleted();
    if (!matchesPageQuery(args.page, currentPage.current, pagesRef.current)) {
      // 工具正在后台编辑另一个 Tab：不把草稿/步骤清单误画到当前页，仅清空旧草稿并作状态提示。
      if (all.some(isLive)) {
        applying.current = true;
        a.updateScene({ elements: all.filter((e) => !isLive(e)), captureUpdate: CaptureUpdateAction.NEVER });
        applying.current = false;
      }
      setLiveSteps([]);
      const q = String(args.page).trim();
      const targetTitle = pagesRef.current.find((p) => p.id === q || p.title === q)?.title ?? q;
      setBusy(`Agent 正在后台更新页面「${targetTitle}」…`);
      return;
    }
    const existingIds = new Set(all.filter((e) => !e.isDeleted && !isLive(e)).map((e) => e.id));
    const plan = livePlan(args, final, all);
    // 如果调用先在服务端完成、面板挂载加载完毕后才收到同一批 tool-input，所有带 id 的新骨架都已在画布上，
    // 跳过草稿预览以免往右侧再画一份幽灵图形把视口带偏。
    if (
      plan.skeletons.length > 0 &&
      plan.skeletons.every((s) => typeof s.id === "string" && s.id.startsWith(LIVE_PREFIX) && existingIds.has(s.id.slice(LIVE_PREFIX.length)))
    ) {
      return;
    }
    const converted = convertToExcalidrawElements(plan.skeletons as never, { regenerateIds: false }) as unknown as El[];
    // convert 给标签另生的文字元素也得带草稿前缀（不然存回去、交给模型时认不出是草稿）。
    const rename = new Map<string, string>();
    for (const e of converted) if (!isLive(e)) rename.set(e.id, `${LIVE_PREFIX}${e.id}`);
    const ghosts: El[] = converted.map((e) => ({
      ...e,
      id: rename.get(e.id) ?? e.id,
      boundElements: Array.isArray(e.boundElements) ? e.boundElements.map((b: any) => (rename.has(b.id) ? { ...b, id: rename.get(b.id) } : b)) : e.boundElements,
      opacity: LIVE_OPACITY,
      locked: true,
    }));
    if (plan.pointer) agentPointer.current = plan.pointer;
    applying.current = true;
    a.updateScene({
      elements: [...all.filter((e) => !isLive(e)), ...ghosts],
      collaborators: agent(plan.targets),
      captureUpdate: CaptureUpdateAction.NEVER,
    } as never);
    applying.current = false;
    setBusy(plan.status);
    const nextSteps = plan.steps ?? [];
    setLiveSteps(nextSteps);
    if (nextSteps.length > 0) setStepsCollapsed(false);
    // 镜头跟着 Agent：框住这次已经画出来的草稿（或要动的图形），最多放大到 100%。
    // 都在视野里就不动（免得一直晃）；整张板缩得太小时，第一次先拉近到看得清。
    // 分步施工：只跟着正在写的那一步（整份草稿可能横跨好几个场景，全框住就缩得看不清）。
    // 这一步只是镜头 / 提示、没有新草稿：镜头不动（别缩回去看全部）。
    const idle = plan.focus !== undefined && plan.focus.length === 0;
    const recent = plan.focus?.length ? ghosts.filter((e) => !e.containerId && plan.focus!.includes(e.id)) : [];
    const work = idle ? [] : recent.length ? recent : ghosts.length ? ghosts.filter((e) => !e.containerId) : all.filter((e) => plan.targets.includes(e.id));
    if (work.length) {
      const zoom = (a.getAppState().zoom?.value as number | undefined) ?? 1;
      if (!inView(a, work) || (!liveFramed.current && zoom < READABLE_ZOOM)) {
        liveFramed.current = true;
        agentFramed.current = true;
        a.scrollToContent(work as never, { fitToContent: true, viewportZoomFactor: 0.9, canvasOffsets: VIEW_PAD, maxZoom: 1, animate: true, duration: 300 });
      }
    }
  };

  /** 草稿拿掉；Agent 光标停一会儿再收起。 */
  const clearLive = (linger = false) => {
    liveFramed.current = false;
    pendingLive.current = null;
    setLiveSteps([]);
    const a = api.current;
    if (!a) return;
    const all = a.getSceneElementsIncludingDeleted();
    if (all.some(isLive)) {
      applying.current = true;
      a.updateScene({ elements: all.filter((e) => !isLive(e)), captureUpdate: CaptureUpdateAction.NEVER } as never);
      applying.current = false;
    }
    const hide = () => {
      cursorTimer.current = null;
      agentPointer.current = null;
      api.current?.updateScene({ collaborators: new Map() } as never);
    };
    if (cursorTimer.current) window.clearTimeout(cursorTimer.current);
    if (linger) {
      // 光标留着，高亮先收：结果已经画出来了。
      api.current?.updateScene({ collaborators: agent([]) } as never);
      cursorTimer.current = window.setTimeout(hide, CURSOR_LINGER_MS);
    } else hide();
  };

  // 卡片的报错、被拦下的资源、用户改了数据：变了就再交一次上下文（不发消息，下一步 Agent 看得到）。
  useEffect(() => {
    let last = cards.noticeKey();
    return cards.subscribe(() => {
      const key = cards.noticeKey();
      if (key === last) return;
      last = key;
      scheduleContext();
    });
  }, [scheduleContext]);

  // 连宿主。
  useEffect(() => {
    app.onhostcontextchanged = (p) => {
      setCtx((c) => ({ ...c, ...p }));
      if (p.theme === "dark" || p.theme === "light") {
        setBoardTheme(p.theme);
        if (api.current) {
          applying.current = true;
          api.current.updateScene({ appState: { theme: p.theme }, captureUpdate: CaptureUpdateAction.NEVER });
          applying.current = false;
        }
      }
      // 进 / 出面板：界面工具只在面板里给。
      if (p.displayMode) toolsChanged();
      if (p.styles?.variables) applyHostStyleVariables(p.styles.variables);
    };
    app.ontoolinputpartial = (p) => showLive(p.arguments ?? {}, false);
    app.ontoolinput = (p) => showLive(p.arguments ?? {}, true);
    app.ontoolresult = (p) => {
      setBusy(null);
      // 画布还没挂上：挂上后再刷新（这时读到的场景可能还是调用之前的）。
      if (!api.current) resultBeforeMount.current = true;
      // canvas_html { open: "full" }：画好之后把这张卡片铺满面板。
      const sc = (p?.structuredContent ?? {}) as Record<string, any>;
      const openCard = sc.open === "full" && typeof sc.card?.id === "string" ? { card: sc.card.id as string, element: String(sc.card.element ?? sc.card.id) } : null;
      const focus: string[] = Array.isArray(sc.focus) ? sc.focus.filter((x: unknown): x is string => typeof x === "string") : [];
      void refresh(false, true)
        .then(() => {
          if (openCard) cards.openFull(openCard.card, openCard.element);
          // Agent 改过画布：交给它的上下文（几个图形、选中了什么）跟着更新，别留着打开时的旧数。
          scheduleContext();
          // 结果点名的图形（建好 / 改好的卡片）：不在视野里就把画面移过去。
          const a = api.current;
          if (!openCard && a && focus.length) {
            const els = a.getSceneElementsIncludingDeleted().filter((e) => !e.isDeleted && focus.includes(e.id));
            if (els.length && !inView(a, els)) a.scrollToContent(els, { fitToContent: true, animate: true });
          }
        })
        .catch((e) => setError(String(e?.message ?? e)))
        .finally(() => clearLive(true));
    };
    app.ontoolcancelled = () => {
      setBusy(null);
      clearLive();
    };
    app.onteardown = async () => {
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
      await save().catch(() => {});
      return {};
    };
    (connecting ??= app.connect())
      .then(() => (firstLoad ??= tool("canvas_load")))
      .then(async (loaded) => {
        const c = app.getHostContext();
        setCtx(c);
        if (c?.styles?.variables) applyHostStyleVariables(c.styles.variables);
        if (isReadOnlyPreview(c)) {
          void app.sendSizeChanged({ height: INLINE_HEIGHT });
        } else if ((c?.displayMode ?? "inline") === "inline") {
          // 仅内联尺寸且可编辑的标准宿主（如 Antigravity aux_pane/inline）：汇报充足高度，侧栏则会忽略并占满全高。
          void app.sendSizeChanged({ height: 640 });
        }
        setConnected(true);
        void refreshDub();
        const scene = loaded as Scene;
        latestScene.current = scene;
        rev.current = scene.rev;
        const loadedPage = scene.page ?? scene.activePage ?? "main";
        currentPage.current = loadedPage;
        setActivePageId(loadedPage);
        if (Array.isArray(scene.pages) && scene.pages.length) {
          pagesRef.current = scene.pages;
          setPages(scene.pages);
        }
        if (typeof scene.manifestRev === "number") manifestRev.current = scene.manifestRev;
        const initPrefs = pickAppPrefs(scene.appState);
        const startTheme = initPrefs.theme === "dark" || initPrefs.theme === "light" ? initPrefs.theme : c?.theme === "dark" ? "dark" : "light";
        setBoardTheme(startTheme);
        syncedPrefs.current = JSON.stringify({ ...initPrefs, theme: startTheme });
        remember(scene.elements);
        syncedOrder.current = scene.elements.filter((e) => !e.isDeleted).map((e) => e.id);
        for (const id of Object.keys(scene.files ?? {})) syncedFiles.current.add(id);
        setReplayRun(latestRun(scene.trace));
        const fresh = freshRun(scene.trace, scene.rev);
        if (fresh && fresh.length > 0 && (scene.pending?.length ?? 0) > 0 && !initialized) {
          initialized = true;
          playedRunId.current = fresh[0].runId;
          pendingPlayback.current = fresh;
          setInitial({ elements: [], appState: { ...initPrefs, theme: startTheme }, files: scene.files ?? {} });
          return;
        }
        const { made, touched, files: madeFiles } = materialize(scene.pending ?? [], scene.elements);
        const elements = restoreElements(byIdLast(scene.elements, touched, made) as never, null, {
          refreshDimensions: true,
          repairBindings: true,
        }) as unknown as El[];
        const bootFiles = { ...(scene.files ?? {}), ...Object.fromEntries(madeFiles.map((f) => [f.id, f])) };
        setInitial({ elements, appState: { ...initPrefs, theme: startTheme }, files: bootFiles });
        // 刚画好的骨架等画布挂上后存回去。
        if ((made.length || touched.length) && !initialized) {
          initialized = true;
          window.setTimeout(() => void save(scene.pending.map((p) => p.id)).catch(() => {}), 300);
        }
      })
      .catch((e) => setError(String(e?.message ?? e)));
  }, [refresh, save]);

  // 轮询：别的会话、终端里的 Agent 改了也看得到。页面隐藏或关闭前及时把未落盘修改刷到服务端。
  useEffect(() => {
    if (!connected) return;
    const t = window.setInterval(() => {
      if (document.visibilityState === "visible") void refresh().catch(() => {});
    }, POLL_MS);
    const flushOnHide = () => {
      if (document.visibilityState === "hidden" && !isInline() && playModeRef.current === "idle") {
        void save().catch(() => {});
      }
    };
    const flushOnClose = () => {
      if (!isInline() && playModeRef.current === "idle") void save().catch(() => {});
    };
    document.addEventListener("visibilitychange", flushOnHide);
    window.addEventListener("pagehide", flushOnClose);
    return () => {
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", flushOnHide);
      window.removeEventListener("pagehide", flushOnClose);
    };
  }, [connected, refresh, save]);

  const onChange = (all: readonly El[], appState: Record<string, any>) => {
    const sidebarOpen = Boolean(appState.openSidebar?.name);
    setHasRightSidebar((prev) => (prev === sidebarOpen ? prev : sidebarOpen));
    if (appState.theme === "dark" || appState.theme === "light") {
      setBoardTheme((prev) => (prev === appState.theme ? prev : appState.theme));
    }
    if (applying.current || inline) return;
    // 回放时画布上是补间出来的画面：不存、不交给模型。
    if (playModeRef.current !== "idle") return;
    const elements = all.filter((e) => !isLive(e));
    const order = elements.filter((e) => !e.isDeleted).map((e) => e.id);
    const orderChanged = order.join(",") !== syncedOrder.current.join(",");
    const prefsChanged = JSON.stringify(pickAppPrefs(appState)) !== syncedPrefs.current;
    if (orderChanged || prefsChanged || elements.some((e) => synced.current.get(e.id) !== e.version)) {
      if (saveTimer.current) window.clearTimeout(saveTimer.current);
      saveTimer.current = window.setTimeout(() => void save().catch((e) => setError(String(e?.message ?? e))), SAVE_DELAY);
    }
    const sel = Object.keys(appState.selectedElementIds ?? {}).sort().join(",");
    if (sel !== lastSelection.current) {
      lastSelection.current = sel;
      scheduleContext();
    }
  };

  const flushBeforePageAction = async () => {
    if (saveTimer.current) {
      window.clearTimeout(saveTimer.current);
      saveTimer.current = null;
    }
    if (playModeRef.current === "idle") {
      await save([], [], currentPage.current).catch(() => {});
    }
  };

  const handlePageAction = async (args: Record<string, unknown>, reloadPage: boolean) => {
    if (pageBusy) return;
    setPageBusy(true);
    try {
      if (reloadPage) await flushBeforePageAction();
      const res = await tool("canvas_pages", args);
      if (Array.isArray(res.pages) && res.pages.length) {
        pagesRef.current = res.pages as PageMeta[];
        setPages(res.pages as PageMeta[]);
      }
      if (typeof res.manifestRev === "number") manifestRev.current = res.manifestRev;
      if (reloadPage) await refresh(true, false);
      else scheduleContext(true);
    } catch (e) {
      setError(String((e as any)?.message ?? e));
    } finally {
      setPageBusy(false);
    }
  };

  // 卡片：读写走服务器工具；发给 Agent 的话只在用户点了之后经 ui/message 发。
  cards.call = tool;
  cards.readOnly = isInline;
  const cardActions = useMemo<CardActions>(
    () => ({
      readOnly: inline,
      send: (text) => {
        const copy = () =>
          navigator.clipboard?.writeText(text).then(
            () => setError("这个宿主不让界面发消息：已复制，粘贴给 Agent 即可"),
            () => setError("这个宿主不让界面发消息"),
          );
        if (!app.getHostCapabilities()?.message) return void copy();
        void app
          .sendMessage({ role: "user", content: [{ type: "text", text }] })
          .then((r) => {
            if (r?.isError) void copy();
          })
          .catch(() => void copy());
      },
      rollback: async (card, version) => {
        try {
          await tool("canvas_card_rollback", { card, version, page: currentPage.current });
          await refresh(false, true);
          await cards.load(card, null);
        } catch (e) {
          setError(`回滚失败：${String((e as Error)?.message ?? e)}`);
        }
      },
      download: (name, text) => {
        void (async () => {
          if (app.getHostCapabilities()?.downloadFile) {
            const r = await app.downloadFile({
              contents: [{ type: "resource", resource: { uri: `file:///${encodeURIComponent(name)}`, mimeType: "text/html", text } }],
            });
            if (r.isError) setError("没有保存：宿主拒绝了，或者取消了");
            return;
          }
          const url = URL.createObjectURL(new Blob([text], { type: "text/html" }));
          const link = document.createElement("a");
          link.href = url;
          link.download = name;
          link.click();
          window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
        })().catch((e) => setError(`导出失败：${String((e as Error)?.message ?? e)}`));
      },
      copy: (text) => {
        void navigator.clipboard?.writeText(text).then(
          () => {},
          () => setError("复制失败：宿主没给剪贴板权限"),
        );
      },
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [inline],
  );

  const initialExcalidrawData = useMemo(
    () =>
      initial
        ? {
            elements: initial.elements as never,
            appState: { ...initial.appState, zenModeEnabled: inline },
            files: initial.files as never,
            libraryItems: loadMergedLibraryItems() as never,
            scrollToContent: true,
          }
        : null,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [initial],
  );

  if (error && !initial) return <div className="note error">画布打不开：{error}</div>;
  if (!initialExcalidrawData) return <div className="note">正在打开画布…</div>;
  return (
    <div
      data-theme={boardTheme}
      style={{ display: "flex", flexDirection: "column", height: inline ? INLINE_HEIGHT : "100vh" }}
    >
      <TabsBar
        pages={pages}
        activeId={activePageId}
        busy={pageBusy}
        inline={inline}
        onSwitch={(id) => void handlePageAction({ action: "switch", page: id }, true)}
        onCreate={() => void handlePageAction({ action: "create" }, true)}
        onRename={(id, title) => void handlePageAction({ action: "rename", page: id, title }, false)}
        onDelete={(id) => void handlePageAction({ action: "delete", page: id }, true)}
      />
      <div
        ref={boardEl}
        style={{ position: "relative", flex: 1, minHeight: 0 }}
        onPointerDownCapture={(ev) => {
          // 回放时点画布：先停下（能拖动看看），点「▶」接着放、点「⏭」回到可编辑的画布。
          if (playModeRef.current === "playing" && !(ev.target as HTMLElement)?.closest?.(".steps-dock, .step-caption")) {
            userTouchedCanvas.current = true;
            pause();
          }
        }}
      >
        <Excalidraw
        excalidrawAPI={(a) => {
          api.current = a as unknown as Api;
          currentApi = a as unknown as ViewApi;
          setApiReady(true);
          // 载入后缩放到能看全所有图形——除非面板是被 Agent 正在写的调用打开的：那就先对准它画的地方。
          window.setTimeout(() => {
            const live = pendingLive.current;
            pendingLive.current = null;
            const bootPlay = pendingPlayback.current;
            pendingPlayback.current = null;
            if (bootPlay && bootPlay.length > 0) {
              void startRun(bootPlay);
            } else if (resultBeforeMount.current) {
              resultBeforeMount.current = false;
              void refresh(false, true).finally(() => clearLive(true));
            } else if (live) showLive(live.args, live.final);
            if (!agentFramed.current && !bootPlay) api.current?.scrollToContent(undefined, { fitToContent: true });
          }, 50);
        }}
        initialData={initialExcalidrawData}
        onChange={onChange as never}
        onLibraryChange={savePersonalLibraryItems as never}
        validateEmbeddable={isCardLink}
        onLinkOpen={(el, ev) => {
          // 卡片右上角的 ↗（Excalidraw 给带 link 的元素画的）：铺满面板打开，不去开 dock-card:// 地址。
          const info = cardInfo(el);
          if (!info) return;
          ev.preventDefault();
          cards.openFull(info.id, el.id);
        }}
        renderEmbeddable={(el) => (cardInfo(el) ? <BoardCard el={el} /> : null)}
        viewModeEnabled={inline || playMode !== "idle"}
        langCode="zh-CN"
        UIOptions={{ canvasActions: { loadScene: false, saveToActiveFile: false, toggleTheme: true } }}
      >
        <MainMenu>
          <MainMenu.DefaultItems.SaveAsImage />
          <MainMenu.DefaultItems.SearchMenu />
          <MainMenu.DefaultItems.CommandPalette />
          <MainMenu.DefaultItems.Help />
          <MainMenu.DefaultItems.ClearCanvas />
          <MainMenu.Separator />
          <MainMenu.DefaultItems.ToggleTheme />
          <MainMenu.DefaultItems.ChangeCanvasBackground />
        </MainMenu>
      </Excalidraw>
      <CardLayer
        api={apiReady ? (api.current as unknown as CardApi) : null}
        root={boardEl.current}
        actions={cardActions}
        hidden={playMode !== "idle"}
        onSelected={(on) => {
          if (on) boardEl.current?.setAttribute("data-card-selected", "");
          else boardEl.current?.removeAttribute("data-card-selected");
        }}
      />
      <CardFull actions={cardActions} />
      <PlaybackHud
        hud={hud.current}
        mode={liveSteps.length > 0 ? "live" : playMode}
        items={liveSteps.length > 0 ? liveSteps : replayRun.map((r) => ({ say: r.say ?? "" }))}
        liveIndex={Math.max(0, liveSteps.findIndex((s) => s.active))}
        speed={speed}
        voice={voiceSupported() || dub ? voiceOn : null}
        dub={dub}
        exporting={exporting}
        collapsed={stepsCollapsed}
        hasReplayable={replayRun.length > 0}
        hasSidebar={hasRightSidebar}
        onToggleCollapse={() => setStepsCollapsed((c) => !c)}
        onSelectStep={onSelectStep}
        onPlayPause={onPlayPause}
        onSeek={(t) => {
          if (playModeRef.current === "idle") {
            const tl = ensureTimeline();
            if (!tl) return;
            frameCamera(tl);
            play(t);
            pause();
          } else seek(t);
        }}
        onReplay={onReplay}
        onFinish={() => void finishPlayback()}
        onSpeed={onSpeed}
        onVoice={() => void onVoice()}
        onExport={() => void onExport()}
      />
      {inline && Boolean(ctx?.availableDisplayModes?.includes("fullscreen")) && (
        <button className="open" onClick={() => void app.requestDisplayMode({ mode: "fullscreen" })}>
          在面板中编辑
        </button>
      )}
      {busy && liveSteps.length === 0 && <div className="busy">{busy}</div>}
      {error && <div className="toast">{error}</div>}
      </div>
    </div>
  );
}

const style = document.createElement("style");
style.textContent = `
.note { padding: 16px; color: var(--color-text-tertiary, #636366); }
.note.error { color: var(--color-text-danger, #d70015); }
.open { position: absolute; right: 12px; bottom: 12px; z-index: 10; height: 30px; padding: 0 12px; border: 0; border-radius: 8px;
  background: #1c1c1e; color: #fff; font: 500 12px/30px var(--font-sans, -apple-system, sans-serif); cursor: pointer; }
.open:hover { background: #3a3a3c; }
.busy { position: absolute; left: 50%; top: 10px; transform: translateX(-50%); z-index: 10; padding: 4px 10px; border-radius: 999px;
  background: #e8f2ff; color: #0a84ff; font: 500 12px/1.5 var(--font-sans, sans-serif); }
.toast { position: absolute; left: 12px; bottom: 12px; z-index: 10; max-width: 60%; padding: 6px 10px; border-radius: 8px;
  background: #fef2f2; color: #d70015; font: 12px/1.5 var(--font-sans, sans-serif); }
.director-overlay { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; z-index: 15; overflow: visible; }
.step-caption { position: absolute; left: 50%; bottom: 14px; transform: translateX(-50%); z-index: 20; display: flex; align-items: center; gap: 8px;
  max-width: min(720px, calc(100% - 320px)); min-width: 120px; padding: 7px 14px; border-radius: 12px;
  background: rgba(20, 20, 24, 0.84); color: #fff; box-shadow: 0 6px 20px rgba(0,0,0,0.18);
  font: 15px/1.45 var(--font-sans, -apple-system, "PingFang SC", sans-serif); backdrop-filter: blur(8px); pointer-events: none; }
.step-caption--live { background: rgba(10, 88, 202, 0.92); font-size: 12px; border-radius: 999px; padding: 6px 12px; }
.step-badge { flex-shrink: 0; padding: 2px 7px; border-radius: 999px; background: rgba(255,255,255,0.18); font-size: 11px; font-weight: 600; }
.step-say { font-weight: 500; text-align: center; overflow: hidden; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; }
.step-caption--live .step-say { white-space: nowrap; text-overflow: ellipsis; display: block; text-align: left; }
.steps-bar { display: flex; align-items: center; gap: 4px; padding: 6px 8px; border-bottom: 1px solid rgba(0,0,0,0.06); }
.steps-seek { flex: 1; min-width: 40px; accent-color: #7048e8; }
.steps-time { flex-shrink: 0; font-variant-numeric: tabular-nums; font-size: 11px; color: #636366; }
.step-ctl.is-on { background: #efe9ff; border-color: rgba(112,72,232,0.45); color: #5f3dc4; }
[data-theme="dark"] .steps-bar { border-bottom-color: rgba(255,255,255,0.08); }
[data-theme="dark"] .steps-time { color: #a1a1aa; }
[data-theme="dark"] .step-ctl.is-on { background: rgba(139,92,246,0.25); color: #ddd6fe; }
.step-finish-btn { flex-shrink: 0; border: 0; border-radius: 999px; padding: 3px 10px; background: #fff; color: #1c1c1e;
  font: 600 11px/1.4 var(--font-sans, sans-serif); cursor: pointer; }
.step-finish-btn:hover { background: #e5e5ea; }
.steps-dock { position: absolute; right: 12px; bottom: 56px; z-index: 20; width: 300px; max-width: calc(100vw - 24px);
  border-radius: 10px; border: 1px solid rgba(0,0,0,0.1); background: rgba(255,255,255,0.94); color: #1c1c1e;
  box-shadow: 0 6px 20px rgba(0,0,0,0.12); font: 12px/1.4 var(--font-sans, -apple-system, sans-serif); backdrop-filter: blur(8px); overflow: hidden;
  transition: right 180ms ease; }
.steps-dock.is-collapsed { width: auto; max-width: 280px; }
.steps-dock.has-sidebar { right: 320px; }
/* 回放时让出两行字幕的高度：面板窄时字幕会伸到它底下。 */
.steps-dock.is-playing { bottom: 80px; }
.steps-head { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 7px 10px; border-bottom: 1px solid rgba(0,0,0,0.06); }
.steps-dock.is-collapsed .steps-head { border-bottom: 0; }
.steps-title-btn { display: flex; align-items: center; gap: 6px; border: 0; background: none; color: inherit; font: 600 12px/1.3 var(--font-sans, sans-serif); cursor: pointer; padding: 0; white-space: nowrap; }
.steps-actions { display: flex; align-items: center; gap: 4px; }
.step-ctl { border: 1px solid rgba(0,0,0,0.12); background: rgba(255,255,255,0.85); color: #1c1c1e; border-radius: 6px; padding: 2px 6px; font-size: 11px; cursor: pointer; }
.step-ctl:hover:not(:disabled) { background: #f2f2f7; }
.step-ctl:disabled { opacity: 0.35; cursor: default; }
.steps-list { margin: 0; padding: 6px; list-style: none; max-height: 185px; overflow-y: auto; display: flex; flex-direction: column; gap: 3px; }
.steps-item { display: flex; align-items: flex-start; gap: 6px; padding: 4px 6px; border-radius: 6px; color: #48484a; }
.steps-item.is-clickable { cursor: pointer; }
.steps-item.is-clickable:hover { background: rgba(0,0,0,0.04); }
.steps-item.is-current { background: rgba(112, 72, 232, 0.12); color: #4c1d95; font-weight: 600; }
.steps-item.is-done { color: #2f9e44; }
.steps-dot { flex-shrink: 0; width: 15px; text-align: center; font-size: 11px; }
.steps-text { flex: 1; word-break: break-word; }
[data-theme="dark"] .steps-dock { border-color: rgba(255,255,255,0.14); background: rgba(34,34,38,0.92); color: #f2f2f7; }
[data-theme="dark"] .steps-head { border-bottom-color: rgba(255,255,255,0.08); }
[data-theme="dark"] .step-ctl { border-color: rgba(255,255,255,0.16); background: rgba(58,58,62,0.85); color: #f2f2f7; }
[data-theme="dark"] .step-ctl:hover:not(:disabled) { background: rgba(82,82,88,0.9); }
[data-theme="dark"] .steps-item { color: #d1d1d6; }
[data-theme="dark"] .steps-item.is-clickable:hover { background: rgba(255,255,255,0.06); }
[data-theme="dark"] .steps-item.is-current { background: rgba(139, 92, 246, 0.24); color: #ddd6fe; }
[data-theme="dark"] .steps-item.is-done { color: #69db7c; }
.tabs-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; height: 34px; flex-shrink: 0;
  padding: 0 8px; border-bottom: 1px solid #e5e5ea; background: #f7f7f9; color: #1c1c1e;
  font: 12px/1 var(--font-sans, -apple-system, sans-serif); user-select: none; }
.tabs-bar.is-busy { opacity: 0.72; }
.tabs-scroll { display: flex; align-items: center; gap: 4px; flex: 1; min-width: 0; overflow-x: auto; scrollbar-width: none; }
.tabs-scroll::-webkit-scrollbar { display: none; }
.tab-item { display: inline-flex; align-items: center; gap: 5px; height: 24px; max-width: 170px; padding: 0 9px; border-radius: 6px;
  background: transparent; color: #48484a; cursor: pointer; flex-shrink: 0; transition: background 120ms ease, color 120ms ease; }
.tab-item:hover { background: rgba(0,0,0,0.06); }
.tab-item.is-active { background: #fff; color: #1c1c1e; font-weight: 600; box-shadow: 0 1px 2px rgba(0,0,0,0.08); }
.tab-title { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tab-input { width: 108px; height: 20px; padding: 0 4px; border: 1px solid #7048e8; border-radius: 4px; outline: none;
  background: #fff; color: #1c1c1e; font: inherit; }
.tab-close { border: 0; background: none; color: inherit; opacity: 0.55; font-size: 14px; line-height: 1; padding: 0 2px; cursor: pointer; border-radius: 4px; }
.tab-close:hover { opacity: 1; background: rgba(0,0,0,0.08); }
.tab-add { flex-shrink: 0; height: 24px; padding: 0 8px; border: 1px solid rgba(0,0,0,0.12); border-radius: 6px;
  background: #fff; color: #1c1c1e; font: 500 11.5px/22px var(--font-sans, sans-serif); cursor: pointer; }
.tab-add:hover:not(:disabled) { background: #eef0f4; }
.tab-add:disabled { opacity: 0.45; cursor: default; }
[data-theme="dark"] .tabs-bar { border-bottom-color: #2c2c30; background: #1c1c1f; color: #f2f2f7; }
[data-theme="dark"] .tab-item { color: #a1a1aa; }
[data-theme="dark"] .tab-item:hover { background: rgba(255,255,255,0.07); }
[data-theme="dark"] .tab-item.is-active { background: #2c2c32; color: #fff; box-shadow: 0 1px 3px rgba(0,0,0,0.35); }
[data-theme="dark"] .tab-input { background: #141416; color: #fff; border-color: #8b5cf6; }
[data-theme="dark"] .tab-close:hover { background: rgba(255,255,255,0.14); }
[data-theme="dark"] .tab-add { border-color: rgba(255,255,255,0.15); background: #2c2c32; color: #f2f2f7; }
[data-theme="dark"] .tab-add:hover:not(:disabled) { background: #383840; }
.excalidraw .library-menu-browse-button { display: none !important; }
${CARD_CSS}`;
document.head.appendChild(style);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Board />
  </StrictMode>,
);
