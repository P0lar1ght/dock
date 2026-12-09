// Spatial Workspace 的本地状态（都在 localStorage，GUI 本地，不进 Dock）：
// - 摆放：每张会话卡在画布上的左上角。没摆过的按网格找第一个空位（白板 free_slot 的思路）。
// - 成员：画布上放了哪些会话——空间自己记，和经典界面开着哪些页无关。
// - 移出：手动移出时记下 `updatedAt`，之后有新动静（变大）才自动回来。
// - 短名：每台主机给会话编号（s1、s2…），卡片和提及都写 `@本机:s1`；编过就不变。

export interface XY {
  x: number;
  y: number;
}

/** 会话卡左上角（画布坐标），键见 `cardKey`。 */
export type Layout = Record<string, XY>;

/** 会话卡固定宽高：内容变了也不跳。 */
export const CARD_W = 320;
export const CARD_H = 192;
/** 卡片下面挂子代理的那一排：椭圆的大小、离卡片的距离、一排最多几个。 */
export const AGENT_W = 96;
export const AGENT_H = 40;
export const AGENT_GAP = 30;
export const AGENT_MAX = 3;
/** 卡片右边分叉出去的 TODO：每项一个小手绘框，从卡片顶上往下排，最多几项（多的收成「+N」）。 */
export const TODO_X = CARD_W + 64;
export const TODO_W = 232;
export const TODO_H = 30;
export const TODO_GAP = 10;
export const TODO_MAX = 5;
/** 右下分叉出去的应用卡（浏览器 / 桌面 / 别的 MCP）：在 TODO 那一列下面横着排，最多几张。 */
export const APP_W = 192;
export const APP_H = 128;
export const APP_GAP = 16;
export const APP_MAX = 3;
/** 一格：卡片 + 右边 TODO / 应用卡；卡片 + 下面子代理 / 应用卡。 */
const CELL_W = TODO_X + Math.max(TODO_W, APP_MAX * APP_W + (APP_MAX - 1) * APP_GAP) + 80;
const CELL_H = CARD_H + AGENT_GAP + Math.max(AGENT_H, APP_H) + 72;
/** 新卡按几列铺。 */
const COLS = 2;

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

const overlaps = (a: XY, b: XY) => a.x < b.x + CELL_W - 8 && b.x < a.x + CELL_W - 8 && a.y < b.y + CELL_H - 8 && b.y < a.y + CELL_H - 8;

/** 每张卡的位置：摆过的照旧，新来的放进第一个不压别人的格子（按行从左到右）。 */
export function placeCards(keys: string[], layout: Layout): Map<string, XY> {
  const out = new Map<string, XY>();
  const taken: XY[] = [];
  for (const k of keys) {
    const at = layout[k];
    if (at) {
      out.set(k, at);
      taken.push(at);
    }
  }
  let slot = 0;
  for (const k of keys) {
    if (out.has(k)) continue;
    for (;;) {
      const at = { x: (slot % COLS) * CELL_W, y: Math.floor(slot / COLS) * CELL_H };
      slot += 1;
      if (!taken.some((t) => overlaps(t, at))) {
        out.set(k, at);
        taken.push(at);
        break;
      }
    }
  }
  return out;
}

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
