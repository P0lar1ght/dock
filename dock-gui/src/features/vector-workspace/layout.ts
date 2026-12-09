// 矢量工作台的摆放：主机框、会话卡的位置存 localStorage（GUI 本地，不进 Dock）。
// 卡片位置相对所在主机框；主机框位置是画布坐标。没摆过的按网格找第一个空位（白板 free_slot 的思路）。

export interface XY {
  x: number;
  y: number;
}

export interface Layout {
  /** 主机框左上角（画布坐标），按网关 id。 */
  hosts: Record<string, XY>;
  /** 会话卡左上角（相对主机框），键见 `cardKey`。 */
  cards: Record<string, XY>;
}

/** 卡片固定宽高：内容变了也不跳。 */
export const CARD_W = 288;
export const CARD_H = 184;
/** 卡片下面挂子代理的那一排：小卡片的大小、离卡片的距离、一排最多几张。 */
export const AGENT_W = 88;
export const AGENT_H = 34;
export const AGENT_GAP = 12;
export const AGENT_MAX = 3;
/** 每张卡占的格子高度：卡片 + 子代理那一排（没有子代理也留着，派出来时不用挪别人）。 */
const SLOT_H = CARD_H + AGENT_GAP + AGENT_H;
const GAP_X = 24;
const GAP_Y = 24;
/** 主机框内边距：上面留出头栏。 */
export const PAD_X = 24;
export const PAD_TOP = 64;
const PAD_BOTTOM = 24;
/** 新卡按几列铺。 */
const COLS = 3;
/** 主机框之间的横向间距。 */
const HOST_GAP = 96;
/** 空主机框（没开着的会话 / 没连上）的大小。 */
const EMPTY_W = PAD_X * 2 + CARD_W * 2 + GAP_X;
const EMPTY_H = PAD_TOP + 120;

const KEY = "dock-gui.vectorWorkspace.layout";

export const cardKey = (host: string, sessionId: string) => `${host}\n${sessionId}`;

export function loadLayout(): Layout {
  try {
    const raw = JSON.parse(localStorage.getItem(KEY) ?? "{}");
    return { hosts: raw?.hosts ?? {}, cards: raw?.cards ?? {} };
  } catch {
    return { hosts: {}, cards: {} };
  }
}

export function saveLayout(layout: Layout) {
  localStorage.setItem(KEY, JSON.stringify(layout));
}

const overlaps = (a: XY, b: XY) =>
  a.x < b.x + CARD_W + GAP_X / 2 && b.x < a.x + CARD_W + GAP_X / 2 && a.y < b.y + SLOT_H + GAP_Y / 2 && b.y < a.y + SLOT_H + GAP_Y / 2;

/** 一台主机里每张卡的位置：摆过的照旧，新来的放进第一个不压别人的格子（按行从左到右）。 */
export function placeCards(host: string, ids: string[], layout: Layout): Map<string, XY> {
  const out = new Map<string, XY>();
  const taken: XY[] = [];
  for (const id of ids) {
    const at = layout.cards[cardKey(host, id)];
    if (at) {
      out.set(id, at);
      taken.push(at);
    }
  }
  let slot = 0;
  for (const id of ids) {
    if (out.has(id)) continue;
    for (;;) {
      const at = {
        x: PAD_X + (slot % COLS) * (CARD_W + GAP_X),
        y: PAD_TOP + Math.floor(slot / COLS) * (SLOT_H + GAP_Y),
      };
      slot += 1;
      if (!taken.some((t) => overlaps(t, at))) {
        out.set(id, at);
        taken.push(at);
        break;
      }
    }
  }
  return out;
}

/** 主机框大小：包住里面所有卡片再加内边距；没有卡片时给一块空框。 */
export function frameSize(cards: Iterable<XY>): { width: number; height: number } {
  let right = 0;
  let bottom = 0;
  for (const c of cards) {
    right = Math.max(right, c.x + CARD_W);
    bottom = Math.max(bottom, c.y + SLOT_H);
  }
  return {
    width: Math.max(EMPTY_W, right + PAD_X),
    height: Math.max(EMPTY_H, bottom + PAD_BOTTOM),
  };
}

/** 主机框的位置：摆过的照旧，新来的接在最右边那个的右边。 */
export function placeHosts(hosts: { id: string; width: number }[], layout: Layout): Map<string, XY> {
  const out = new Map<string, XY>();
  let right = 0;
  for (const h of hosts) {
    const at = layout.hosts[h.id];
    if (at) {
      out.set(h.id, at);
      right = Math.max(right, at.x + h.width);
    }
  }
  for (const h of hosts) {
    if (out.has(h.id)) continue;
    const at = { x: out.size ? right + HOST_GAP : 0, y: 0 };
    out.set(h.id, at);
    right = at.x + h.width;
  }
  return out;
}
