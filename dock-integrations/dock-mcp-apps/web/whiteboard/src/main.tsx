// Dock 白板 MCP App 的界面（规范 io.modelcontextprotocol/ui 2026-01-26）。
//
// - 场景在服务器上（按项目），这里经只给界面用的工具 `whiteboard_load` / `whiteboard_save` 读写；
// - Agent 加的图形先是骨架（pending）：这里用 Excalidraw 的 `convertToExcalidrawElements` 画成完整
//   元素（算箭头路径、排标签），再存回去（`consumed`）；
// - 用户改的：按元素 `version` 只存变了的，同时把「改了什么、选中了什么」交给模型（updateModelContext）；
// - Agent 改的：收到 tool-result（或轮询发现 `rev` 变了）就重载，用 `reconcileElements` 合并；
// - 内联（Gen UI）只看不改，点「在面板中编辑」请求 fullscreen，宿主把它放进常驻面板。
// - 面板里那份还给宿主几颗界面工具（viewTools.ts：选中、视野、挪视图、截图），模型经宿主调。
// - Agent 还在写参数时（tool-input-partial），先画半透明的草稿、高亮要动的图形，画布跟着 Agent
//   的光标走（live.ts 算位置）；结果到了换成真的。草稿不存回去、不交给模型。

import "./shim";
import { StrictMode, useCallback, useEffect, useMemo, useRef, useState } from "react";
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
import {
  DirectorOverlay,
  extractLatestRun,
  latestRunAll,
  stepDurationMs,
  StepsPanel,
  type DirectorCue,
  type LiveStepPreview,
  type TraceStep,
} from "./steps";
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

const app = new App({ name: "dock-whiteboard", version: "0.1.0" }, { tools: { listChanged: true } }, { autoResize: false });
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
function materialize(pending: Record<string, any>[], existing: readonly El[]): { made: El[]; touched: El[] } {
  if (pending.length === 0) return { made: [], touched: [] };
  const pendingIds = new Set(pending.map((p) => p.id));
  const byId = new Map(existing.filter((e) => !e.isDeleted).map((e) => [e.id, e]));
  const outside: { arrow: string; end: "start" | "end"; target: string }[] = [];
  const rawParts: Record<string, any>[] = [];
  const skeletons: Record<string, any>[] = [];
  for (const p of pending) {
    if (typeof p.customData?.dockStampPart === "string") {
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
    const copy = { ...p };
    for (const end of ["start", "end"] as const) {
      const target = p[end]?.id;
      if (target && !pendingIds.has(target)) {
        delete copy[end];
        if (byId.has(target)) outside.push({ arrow: p.id, end, target });
      }
    }
    skeletons.push(copy);
  }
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
  return { made, touched };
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
  const l = stampId ? stampLabel : label(e, all);
  const r = Math.round;
  const kind = stampId ? `stamp[${stampId}]` : e.type;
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
  const [replayBatch, setReplayBatch] = useState<TraceStep[]>([]);
  const [playMode, setPlayMode] = useState<"idle" | "playing" | "review">("idle");
  const [stepIdx, setStepIdx] = useState(0);
  const [paused, setPaused] = useState(false);
  const [stepsCollapsed, setStepsCollapsed] = useState(true);
  const [activeCues, setActiveCues] = useState<DirectorCue[]>([]);
  const [cueKey, setCueKey] = useState("init");
  const [initial, setInitial] = useState<{ elements: El[]; appState: Record<string, any>; files: Record<string, any> } | null>(null);
  const rev = useRef(0);
  const currentPage = useRef("main");
  const pagesRef = useRef<PageMeta[]>([{ id: "main", title: "画布 1" }]);
  const manifestRev = useRef(0);
  const latestScene = useRef<Scene | null>(null);
  const playedRunId = useRef<string | null>(null);
  const playTimer = useRef<number | null>(null);
  const playModeRef = useRef<"idle" | "playing" | "review">("idle");
  const pendingPlayback = useRef<TraceStep[] | null>(null);
  const userTouchedCanvas = useRef(false);
  const replayBatchRef = useRef<TraceStep[]>([]);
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
    const r = await tool("whiteboard_save", {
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
      const lines = [`当前白板页面「${pageTitle}」(id=${currentPage.current}，第 ${rev.current} 版)，${live.length} 个图形。`];
      if (allPages.length > 1) {
        lines.push(`所有页面：${allPages.map((p) => `${p.title}(${p.id})`).join("、")}。`);
      }
      if (recent.current.length) lines.push(`用户刚在该页改了：${recent.current.join("；")}。`);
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
    const { made, touched } = materialize(r.pending ?? [], [...local, ...remote]);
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

  const stopPlayTimer = () => {
    if (playTimer.current) {
      window.clearTimeout(playTimer.current);
      playTimer.current = null;
    }
  };

  const renderTraceStep = useCallback((step: TraceStep) => {
    const a = api.current;
    if (!a) return;
    const base = (step.elements ?? []) as El[];
    const { made, touched } = materialize(step.pending ?? [], base);
    const combined = restoreElements(byIdLast(base, touched, made) as never, null, {
      refreshDimensions: true,
      repairBindings: true,
    }) as unknown as El[];
    const refOrder: string[] = [];
    for (const e of base) refOrder.push(e.id);
    for (const p of step.pending ?? []) {
      if (typeof p.id === "string") {
        refOrder.push(p.id);
        refOrder.push(`${p.id}-label`);
      }
    }
    const ordered = sortByRemoteOrder(combined, refOrder);
    applying.current = true;
    a.updateScene({ elements: ordered, captureUpdate: CaptureUpdateAction.NEVER });
    applying.current = false;
    const focusCue = (step.cues ?? []).find((c) => c.kind === "focus" && Array.isArray(c.ids) && c.ids.length > 0);
    const focusEls = focusCue?.ids ? ordered.filter((e) => focusCue.ids!.includes(e.id)) : [];
    const targetEls = focusEls.length ? focusEls : ordered.filter((e) => !e.containerId);
    if (targetEls.length && (focusEls.length > 0 || !inView(a, targetEls))) {
      agentFramed.current = true;
      a.scrollToContent(targetEls as never, {
        fitToContent: true,
        viewportZoomFactor: 0.9,
        canvasOffsets: VIEW_PAD,
        maxZoom: 1,
        animate: true,
        duration: 280,
      });
    }
    setActiveCues(step.cues ?? []);
    setCueKey(`${step.runId}:${step.step}:${Date.now()}`);
  }, []);

  const finishPlayback = useCallback(async () => {
    stopPlayTimer();
    playModeRef.current = "idle";
    userTouchedCanvas.current = false;
    setPlayMode("idle");
    setPaused(false);
    setActiveCues([]);
    setStepsCollapsed(true);
    if (replayBatchRef.current.length > 0) setStepIdx(replayBatchRef.current.length - 1);
    const latest = latestScene.current;
    if (latest) {
      await applySceneSnapshot(latest, true).catch(() => {});
    }
  }, [applySceneSnapshot]);

  const showPlaybackStep = useCallback(
    (batch: TraceStep[], idx: number, mode: "playing" | "review", isPaused: boolean) => {
      stopPlayTimer();
      const clamped = Math.max(0, Math.min(batch.length - 1, idx));
      const step = batch[clamped];
      if (!step) return;
      playModeRef.current = mode;
      userTouchedCanvas.current = false;
      replayBatchRef.current = batch;
      setReplayBatch(batch);
      setPlayMode(mode);
      setStepIdx(clamped);
      setPaused(isPaused);
      setStepsCollapsed(false);
      renderTraceStep(step);
      if (mode === "playing" && !isPaused) {
        const waitMs = stepDurationMs(step);
        playTimer.current = window.setTimeout(() => {
          if (clamped + 1 < batch.length) {
            showPlaybackStep(batch, clamped + 1, "playing", false);
          } else {
            void finishPlayback();
          }
        }, waitMs);
      }
    },
    [finishPlayback, renderTraceStep],
  );

  const reload = async (force: boolean, dropLive = false) => {
    const a = api.current;
    if (!a) return;
    const r = (await tool(
      "whiteboard_load",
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
      stopPlayTimer();
      playModeRef.current = "idle";
      setPlayMode("idle");
      setPaused(false);
      setActiveCues([]);
      setLiveSteps([]);
      currentPage.current = loadedPage;
      setActivePageId(loadedPage);
      synced.current.clear();
      syncedFiles.current.clear();
      recent.current = [];
      lastSelection.current = "";

      const batch = latestRunAll(r.trace);
      replayBatchRef.current = batch;
      setReplayBatch(batch);
      setStepIdx(batch.length ? batch.length - 1 : 0);

      const remotePrefs = pickAppPrefs(r.appState);
      if (remotePrefs.theme === "dark" || remotePrefs.theme === "light") setBoardTheme(remotePrefs.theme);
      const freshRun = extractLatestRun(r.trace, r.rev);
      if (freshRun && freshRun.length > 0 && (r.pending?.length ?? 0) > 0 && playedRunId.current !== freshRun[0].runId) {
        playedRunId.current = freshRun[0].runId;
        rev.current = r.rev;
        a.history?.clear();
        showPlaybackStep(freshRun, 0, "playing", false);
        return;
      }
      const remote = r.elements ?? [];
      const { made, touched } = materialize(r.pending ?? [], remote);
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

    const batch = latestRunAll(r.trace);
    replayBatchRef.current = batch;
    setReplayBatch(batch);
    const freshRun = extractLatestRun(r.trace, r.rev);
    if (freshRun && freshRun.length > 0 && playedRunId.current !== freshRun[0].runId) {
      playedRunId.current = freshRun[0].runId;
      rev.current = r.rev;
      setLiveSteps([]);
      showPlaybackStep(freshRun, 0, "playing", false);
      return;
    }
    if (playModeRef.current !== "idle") {
      stopPlayTimer();
      playModeRef.current = "idle";
      setPlayMode("idle");
      setPaused(false);
      setActiveCues([]);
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
    const work = ghosts.length ? ghosts.filter((e) => !e.containerId) : all.filter((e) => plan.targets.includes(e.id));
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
    app.ontoolresult = () => {
      setBusy(null);
      // 画布还没挂上：挂上后再刷新（这时读到的场景可能还是调用之前的）。
      if (!api.current) resultBeforeMount.current = true;
      void refresh(false, true)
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
      .then(() => (firstLoad ??= tool("whiteboard_load")))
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
        const batch = latestRunAll(scene.trace);
        if (batch.length) {
          replayBatchRef.current = batch;
          setReplayBatch(batch);
          setStepIdx(batch.length - 1);
        }
        const freshRun = extractLatestRun(scene.trace, scene.rev);
        if (freshRun && freshRun.length > 0 && (scene.pending?.length ?? 0) > 0 && !initialized) {
          initialized = true;
          playedRunId.current = freshRun[0].runId;
          pendingPlayback.current = freshRun;
          setInitial({ elements: [], appState: { ...initPrefs, theme: startTheme }, files: scene.files ?? {} });
          return;
        }
        const { made, touched } = materialize(scene.pending ?? [], scene.elements);
        const elements = restoreElements(byIdLast(scene.elements, touched, made) as never, null, {
          refreshDimensions: true,
          repairBindings: true,
        }) as unknown as El[];
        setInitial({ elements, appState: { ...initPrefs, theme: startTheme }, files: scene.files ?? {} });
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
    if (playModeRef.current === "playing") {
      // 只在用户真正在画布内交互操作（而非 Excalidraw 内部异步测字/修绑定）后才终止施工动画接管。
      if (userTouchedCanvas.current) {
        const activeTool = appState.activeTool?.type;
        const editingTool = activeTool && activeTool !== "selection" && activeTool !== "hand";
        const dragged = all.some((e) => !isLive(e) && appState.draggingElement && e.id === appState.draggingElement.id);
        if (editingTool || dragged) {
          void finishPlayback();
        }
      }
      return;
    }
    if (playModeRef.current === "review") return;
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
      const res = await tool("whiteboard_pages", args);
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

  if (error && !initial) return <div className="note error">白板打不开：{error}</div>;
  if (!initialExcalidrawData) return <div className="note">正在打开白板…</div>;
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
        style={{ position: "relative", flex: 1, minHeight: 0 }}
        onPointerDownCapture={(ev) => {
          if (playModeRef.current === "playing" && !(ev.target as HTMLElement)?.closest?.(".steps-dock, .step-caption")) {
            userTouchedCanvas.current = true;
          }
        }}
      >
        <Excalidraw
        excalidrawAPI={(a) => {
          api.current = a as unknown as Api;
          currentApi = a as unknown as ViewApi;
          // 载入后缩放到能看全所有图形——除非面板是被 Agent 正在写的调用打开的：那就先对准它画的地方。
          window.setTimeout(() => {
            const live = pendingLive.current;
            pendingLive.current = null;
            const bootPlay = pendingPlayback.current;
            pendingPlayback.current = null;
            if (bootPlay && bootPlay.length > 0) {
              showPlaybackStep(bootPlay, 0, "playing", false);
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
        viewModeEnabled={inline || playMode === "review"}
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
      <DirectorOverlay apiRef={api} cues={activeCues} cueKey={cueKey} />
      <StepsPanel
        mode={liveSteps.length > 0 ? "live" : playMode}
        items={liveSteps.length > 0 ? liveSteps : replayBatch}
        activeIndex={liveSteps.length > 0 ? Math.max(0, liveSteps.findIndex((s) => s.active)) : stepIdx}
        paused={paused}
        collapsed={stepsCollapsed}
        hasReplayable={replayBatch.length > 0}
        hasSidebar={hasRightSidebar}
        onToggleCollapse={() => setStepsCollapsed((c) => !c)}
        onSelectStep={(idx) => {
          if (replayBatch.length) showPlaybackStep(replayBatch, idx, "review", true);
        }}
        onPrev={() => {
          if (replayBatch.length && stepIdx > 0) showPlaybackStep(replayBatch, stepIdx - 1, "review", true);
        }}
        onNext={() => {
          if (replayBatch.length && stepIdx + 1 < replayBatch.length) showPlaybackStep(replayBatch, stepIdx + 1, "review", true);
        }}
        onTogglePause={() => {
          if (playMode !== "playing" || !replayBatch.length) return;
          if (paused) showPlaybackStep(replayBatch, stepIdx, "playing", false);
          else {
            stopPlayTimer();
            setPaused(true);
          }
        }}
        onReplay={() => {
          if (replayBatch.length) showPlaybackStep(replayBatch, 0, "playing", false);
        }}
        onFinish={() => void finishPlayback()}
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
  max-width: min(680px, calc(100vw - 260px)); padding: 6px 12px; border-radius: 999px;
  background: rgba(28, 28, 30, 0.9); color: #fff; box-shadow: 0 6px 20px rgba(0,0,0,0.18);
  font: 12px/1.4 var(--font-sans, -apple-system, sans-serif); backdrop-filter: blur(8px); }
.step-caption--live { background: rgba(10, 88, 202, 0.92); }
.step-badge { flex-shrink: 0; padding: 2px 7px; border-radius: 999px; background: rgba(255,255,255,0.18); font-size: 11px; font-weight: 600; }
.step-say { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
.step-finish-btn { flex-shrink: 0; border: 0; border-radius: 999px; padding: 3px 10px; background: #fff; color: #1c1c1e;
  font: 600 11px/1.4 var(--font-sans, sans-serif); cursor: pointer; }
.step-finish-btn:hover { background: #e5e5ea; }
.steps-dock { position: absolute; right: 12px; bottom: 56px; z-index: 20; width: 268px; max-width: calc(100vw - 24px);
  border-radius: 10px; border: 1px solid rgba(0,0,0,0.1); background: rgba(255,255,255,0.94); color: #1c1c1e;
  box-shadow: 0 6px 20px rgba(0,0,0,0.12); font: 12px/1.4 var(--font-sans, -apple-system, sans-serif); backdrop-filter: blur(8px); overflow: hidden;
  transition: right 180ms ease; }
.steps-dock.is-collapsed { width: auto; max-width: 280px; }
.steps-dock.has-sidebar { right: 320px; }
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
`;
document.head.appendChild(style);

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Board />
  </StrictMode>,
);
