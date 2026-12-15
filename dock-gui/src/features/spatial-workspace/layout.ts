// Spatial Workspace 的本地状态（都在 localStorage，GUI 本地，不进 Dock）：
// - 摆放：每张会话卡在画布上的左上角。没摆过的按网格找第一个空位（白板 free_slot 的思路）。
// - 成员：画布上放了哪些会话——空间自己记，和经典界面开着哪些页无关。
// - 移出：手动移出时记下 `updatedAt`，之后有新动静（变大）才自动回来。
// - 短名：每台主机给会话编号（s1、s2…），卡片和提及都写 `@本机:s1`；编过就不变。

import type { NoteColor, ZoneColor } from "./theme";

export interface XY {
  x: number;
  y: number;
}

/**
 * 会话左上角（画布坐标），键见 `cardKey`；`w / h` 是拉过的大小（没拉过用 CARD_W / CARD_H）。
 * 整理（重排）只清位置、留着大小，所以可能只有 `w / h` 没有 `x / y`。
 */
export type Layout = Record<string, Partial<XY> & { w?: number; h?: number }>;

/** 这张会话的大小：拉过的，或默认。 */
export const cardSize = (layout: Layout, key: string): Footprint => ({ w: layout[key]?.w ?? CARD_W, h: layout[key]?.h ?? CARD_H });
/** 会话最小能拉到多小（小人 + 两行气泡 + 名字放得下）。 */
export const CARD_MIN_W = 280;
export const CARD_MIN_H = 172;

/** 画布能缩到多小 / 放到多大（缩放滑杆的两头）。 */
export const ZOOM_MIN = 0.05;
export const ZOOM_MAX = 2;

/** 会话卡固定宽高：内容变了也不跳。 */
export const CARD_W = 320;
export const CARD_H = 192;
/** 会话下面挂子代理的那一排：每个（小孩 + 气泡 + 手写名字）的大小、离会话的距离、一排最多几个。 */
export const AGENT_W = 250;
export const AGENT_H = 142;
/** 会话和子代理之间留的空：线上要写派发的那句话。 */
export const AGENT_GAP = 90;
export const AGENT_MAX = 3;
/** 卡片右边分叉出去的 TODO：每项一个小手绘框，从卡片顶上往下排，最多几项（多的收成「+N」）。 */
/** TODO / 应用那一列离会话（或子代理那一排）右边缘多远。 */
export const LANE_X_GAP = 64;
export const TODO_W = 232;
export const TODO_H = 30;
export const TODO_GAP = 10;
export const TODO_MAX = 5;
/** 分叉出去的应用卡：桌面（只有画面）、别的 MCP（通用卡）在 TODO 那一列里往下接着排。 */
export const APP_W = 232;
export const APP_H = 128;
export const CUA_H = 168;
export const APP_GAP = 14;
export const APP_MAX = 3;
/** 浏览器卡（能操作的真浏览器）：单独一列，在 TODO / 应用那一列右边。 */
export const BROWSER_W = 560;
export const BROWSER_H = 400;
/** 带界面的 MCP App（白板这类）：界面直接挂进卡片，和浏览器卡一列。 */
export const EMBED_W = 600;
export const EMBED_H = 440;
export const LANE_GAP = 44;
/** 折叠起来的应用（浏览器 / 桌面 / MCP）：缩成一个小标签，接在 TODO 那一列里。 */
export const FOLD_W = 150;
export const FOLD_H = 34;
/** 两张会话之间、一行之间留的空。 */
export const GAP_X = 96;
export const GAP_Y = 80;
/** 一行最宽多少（画布坐标）：超了换行。 */
const ROW_W = 2200;

/** 分区框与便签的默认尺寸与最小尺寸。 */
export const ZONE_DEFAULT_W = 640;
export const ZONE_DEFAULT_H = 420;
export const ZONE_MIN_W = 240;
export const ZONE_MIN_H = 160;
export const NOTE_DEFAULT_W = 220;
export const NOTE_DEFAULT_H = 160;
export const NOTE_MIN_W = 140;
export const NOTE_MIN_H = 100;

/** 一张会话连同它分叉出去的东西占多大（默认摆放、避让都按它）。 */
export interface Footprint {
  w: number;
  h: number;
}
const PREFIX = "dock-gui.spatialWorkspace.";
const OLD_PREFIX = "dock-gui.vectorWorkspace.";

export const cardKey = (host: string, sessionId: string) => `${host}\n${sessionId}`;

function read<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(PREFIX + key);
    return raw === null ? fallback : ((JSON.parse(raw) as T) ?? fallback);
  } catch {
    return fallback;
  }
}
const write = (key: string, value: unknown) => localStorage.setItem(PREFIX + key, JSON.stringify(value));

// ---- 摆放 ----

export const loadLayout = (): Layout => read<Layout>("layout", {});
export const saveLayout = (layout: Layout) => write("layout", layout);

type Rect = { x: number; y: number; w: number; h: number };
const hits = (a: Rect, b: Rect) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

/**
 * 每张卡的位置：摆过的照旧；新来的按行排（一行排满 ROW_W 换行），每张按它自己的占地大小，
 * 不压已经摆好的。占地变了（多了浏览器卡）没摆过的会跟着重排。
 */
export function placeCards(keys: string[], layout: Layout, size: (key: string) => Footprint): Map<string, XY> {
  const out = new Map<string, XY>();
  const taken: Rect[] = [];
  for (const k of keys) {
    const at = layout[k];
    if (at?.x === undefined || at.y === undefined) continue;
    out.set(k, { x: at.x, y: at.y });
    const f = size(k);
    taken.push({ x: at.x, y: at.y, w: f.w, h: f.h });
  }
  let x = 0;
  let y = 0;
  let rowH = 0;
  for (const k of keys) {
    if (out.has(k)) continue;
    const f = size(k);
    for (let guard = 0; guard < 400; guard++) {
      if (x > 0 && x + f.w > ROW_W) {
        x = 0;
        y += rowH + GAP_Y;
        rowH = 0;
      }
      const r = { x, y, w: f.w, h: f.h };
      const hit = taken.find((t) => hits(r, t));
      if (!hit) break;
      x = hit.x + hit.w + GAP_X;
    }
    out.set(k, { x, y });
    taken.push({ x, y, w: f.w, h: f.h });
    x += f.w + GAP_X;
    rowH = Math.max(rowH, f.h);
  }
  return out;
}

/**
 * 仅重排选中的一批会话：从它们当前包围盒的左上角出发紧凑排开，避开未选中的卡片，保留大小。
 */
export function tidySelection(selectedKeys: string[], allKeys: string[], layout: Layout, size: (key: string) => Footprint): Layout {
  const selSet = new Set(selectedKeys);
  const taken: Rect[] = [];
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  const placed = placeCards(allKeys, layout, size);
  for (const k of allKeys) {
    const pos = placed.get(k);
    if (!pos) continue;
    const f = size(k);
    if (selSet.has(k)) {
      minX = Math.min(minX, pos.x);
      minY = Math.min(minY, pos.y);
      maxX = Math.max(maxX, pos.x + f.w);
    } else {
      taken.push({ x: pos.x, y: pos.y, w: f.w, h: f.h });
    }
  }
  if (!Number.isFinite(minX)) return layout;
  const limitX = Math.max(minX + ROW_W, maxX);
  let x = minX;
  let y = minY;
  let rowH = 0;
  const next: Layout = { ...layout };
  for (const k of selectedKeys) {
    const f = size(k);
    for (let guard = 0; guard < 400; guard++) {
      if (x > minX && x + f.w > limitX) {
        x = minX;
        y += rowH + GAP_Y;
        rowH = 0;
      }
      const r = { x, y, w: f.w, h: f.h };
      const hit = taken.find((t) => hits(r, t));
      if (!hit) break;
      x = hit.x + hit.w + GAP_X;
    }
    next[k] = { ...next[k], x: Math.round(x), y: Math.round(y) };
    taken.push({ x, y, w: f.w, h: f.h });
    x += f.w + GAP_X;
    rowH = Math.max(rowH, f.h);
  }
  return next;
}

/**
 * 碰撞轻推避让：当 anchorKey 变大（拉大或展开浏览器/App 大卡）压住邻居时，
 * 把被压住的邻居顺势往右推开，不撞其他卡片。没有重叠时直接返回原 layout 引用。
 */
export function resolveCollisions(keys: string[], layout: Layout, size: (key: string) => Footprint, anchorKey: string): Layout {
  const placed = placeCards(keys, layout, size);
  const anchorPos = placed.get(anchorKey);
  if (!anchorPos) return layout;
  const rects = new Map<string, Rect>();
  for (const k of keys) {
    const p = placed.get(k);
    if (!p) continue;
    const f = size(k);
    rects.set(k, { x: p.x, y: p.y, w: f.w, h: f.h });
  }
  const ordered = [...rects.entries()].filter(([k]) => k !== anchorKey).sort((a, b) => a[1].x - b[1].x || a[1].y - b[1].y);
  let changed = false;
  const next: Layout = { ...layout };
  // 至多传两轮连锁推开
  for (let pass = 0; pass < 2; pass++) {
    let movedInPass = false;
    const fixed: Rect[] = [rects.get(anchorKey)!];
    for (const [k, r] of ordered) {
      let cur = { ...r };
      let pushed = false;
      for (let guard = 0; guard < 120; guard++) {
        const blocker = fixed.find((t) => hits(cur, t));
        if (!blocker) break;
        cur.x = Math.round(blocker.x + blocker.w + GAP_X);
        pushed = true;
      }
      if (pushed) {
        rects.set(k, cur);
        next[k] = { ...next[k], x: cur.x, y: cur.y };
        changed = true;
        movedInPass = true;
      }
      fixed.push(cur);
    }
    if (!movedInPass) break;
  }
  return changed ? next : layout;
}

// ---- 分叉出去的卡片：拖过的位置、关掉的 ----

/**
 * 键 `cardKey + "\n" + 分叉键`（`todo:<文字>` / `agent:<id>` / `app:<种类>:<服务>`）。
 * `x / y` 是拖过的位置（相对会话卡），`w / h` 是拉过的大小；`closed` 是关掉时的「签名」——签名变了（有新动静）就再出来。
 * `folded`：应用卡折叠成小标签（连线中点那颗钮切换）；有新动静也不自己展开。
 */
export type Branches = Record<string, { x?: number; y?: number; w?: number; h?: number; closed?: string; folded?: boolean }>;
export const loadBranches = (): Branches => read<Branches>("branches", {});
export const saveBranches = (b: Branches) => write("branches", b);
export const branchKey = (card: string, branch: string) => `${card}\n${branch}`;

// ---- 成员 / 移出 ----

/** 放在画布上的会话（`cardKey` → 放进来的时间）。 */
export type Members = Record<string, number>;
/** 移出的会话（`cardKey` → 移出时的 `updatedAt`）。 */
export type Hidden = Record<string, number>;

/** 没存过（第一次进空间）是 `null`：由画布拿当时开着的会话垫一次底。 */
export const loadMembers = (): Members | null => read<Members | null>("members", null);
export const saveMembers = (m: Members) => write("members", m);

export function loadHidden(): Hidden {
  const now = read<Hidden | null>("hidden", null);
  if (now) return now;
  // 改名前（矢量工作台）移出过的照旧不画。
  try {
    return JSON.parse(localStorage.getItem(OLD_PREFIX + "hidden") ?? "{}") ?? {};
  } catch {
    return {};
  }
}
export const saveHidden = (h: Hidden) => write("hidden", h);

// ---- 短名 ----

type Handles = Record<string, { next: number; ids: Record<string, number> }>;
let handles: Handles | null = null;

/** 会话在这台主机上的编号（s1、s2…）：第一次见到时编，之后不变。 */
export function handleOf(host: string, sessionId: string): string {
  handles ??= read<Handles>("handles", {});
  const h = (handles[host] ??= { next: 1, ids: {} });
  let n = h.ids[sessionId];
  if (n === undefined) {
    n = h.next++;
    h.ids[sessionId] = n;
    write("handles", handles);
  }
  return `s${n}`;
}

/** 提及里主机的短名：本机写「本机」，远程用连接名。 */
export const hostLabel = (host: string, name: string) => (host === "local" ? "本机" : name);

/** 卡片 / 提及上的完整短名：`@本机:s1`。 */
export const mention = (host: string, name: string, sessionId: string) => `@${hostLabel(host, name)}:${handleOf(host, sessionId)}`;

// ---- 分区框（Zone）与空间便签（Sticky Note） ----

export interface ZoneItem {
  id: string;
  title: string;
  x: number;
  y: number;
  w: number;
  h: number;
  color: ZoneColor;
  createdAt: number;
}

export interface NoteItem {
  id: string;
  text: string;
  x: number;
  y: number;
  w: number;
  h: number;
  color: NoteColor;
  createdAt: number;
}

export const loadZones = (): ZoneItem[] => read<ZoneItem[]>("zones", []);
export const saveZones = (zones: ZoneItem[]) => write("zones", zones);

export const loadNotes = (): NoteItem[] => read<NoteItem[]>("notes", []);
export const saveNotes = (notes: NoteItem[]) => write("notes", notes);

/** 判断点或矩形中心是否落在一个分区框内部。 */
export function insideZone(z: Pick<ZoneItem, "x" | "y" | "w" | "h">, rect: { x: number; y: number; w: number; h: number }): boolean {
  const cx = rect.x + rect.w / 2;
  const cy = rect.y + rect.h / 2;
  return cx >= z.x && cx <= z.x + z.w && cy >= z.y && cy <= z.y + z.h;
}

// ---- 工作台视图状态持久化（开着的 MCP App 面板、小地图、HUD 收起） ----

export const loadOpened = (): Record<string, string[]> => read<Record<string, string[]>>("opened", {});
export const saveOpened = (opened: Record<string, string[]>) => write("opened", opened);

export const loadMinimap = (): boolean => read<boolean>("minimap", false);
export const saveMinimap = (on: boolean) => write("minimap", on);

export const loadHudCollapsed = (): boolean => read<boolean>("hudCollapsed", false);
export const saveHudCollapsed = (collapsed: boolean) => write("hudCollapsed", collapsed);
