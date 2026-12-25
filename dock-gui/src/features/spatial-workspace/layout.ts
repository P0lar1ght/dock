// Spatial Workspace 的本地状态（都在 localStorage，GUI 本地，不进 Dock）：
// - 摆放：每张会话卡在画布上的左上角。第一次出现时找好空位就存下来（settle），之后只有拖动、拉大小、
//   整理会动它——列表换顺序、分叉变多都不挪卡片。分叉出去的东西也一样：第一次出现时找最近的空位，之后不动。
// - 视口：看到哪、放多大，下次打开还在那。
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
 * 没有 `x / y` = 还没定位（第一次出现、只拉过大小），由 `settle` 补上。
 * `forks`：分叉出去的每一块（TODO 一列、子代理的每个位子、每张应用卡）相对会话卡的位置，也由 `settle` 定；
 * 用户自己拖过的在 branches 里，盖过这里的。
 */
export type Layout = Record<string, Partial<XY> & { w?: number; h?: number; forks?: Record<string, XY> }>;

/** 这张会话的大小：拉过的，或默认。 */
export const cardSize = (layout: Layout, key: string): Footprint => ({ w: Math.max(CARD_MIN_W, layout[key]?.w ?? CARD_W), h: Math.max(CARD_MIN_H, layout[key]?.h ?? CARD_H) });
/** 会话最小能拉到多小（小人 + 工位上几行字 + 名字放得下）。 */
export const CARD_MIN_W = 330;
export const CARD_MIN_H = 196;

/** 画布能缩到多小 / 放到多大（缩放滑杆的两头）。 */
export const ZOOM_MIN = 0.05;
export const ZOOM_MAX = 2;

/**
 * 会话卡固定宽高：内容变了也不跳。人 + 工位（station/）。
 * 连同右边那列 TODO 比两张会话的间距窄、连同上沿短名比两排的间距矮：老的摆放里会话不用挪。
 */
export const CARD_W = 420;
export const CARD_H = 232;
/** 工位之前（只有气泡）的默认大小：老的摆放按它记的分叉位置。 */
const OLD_CARD = { w: 320, h: 192 };
/** 会话下面挂子代理的那一排：每个（小孩 + 气泡 + 手写名字）的大小、离会话的距离、一排最多几个。 */
export const AGENT_W = 250;
export const AGENT_H = 142;
/** 会话和子代理之间留的空：线上要写派发的那句话。 */
export const AGENT_GAP = 90;
export const AGENT_MAX = 3;
/** 卡片右边分叉出去的 TODO：每项一个小手绘框，从卡片顶上往下排，最多几项（多的收成「+N」）。 */
/** TODO / 应用那一列离会话（或子代理那一排）右边缘多远。 */
export const LANE_X_GAP = 48;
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
/** 画布是演的地方：给一块 16:9 的大画面（一场戏就是 16:9），小了看不清人在干什么。 */
export const BOARD_W = 960;
export const BOARD_H = 616;
export const LANE_GAP = 44;
/** 折叠起来的应用（浏览器 / 桌面 / MCP）：缩成一个小标签，接在 TODO 那一列里。 */
export const FOLD_W = 150;
export const FOLD_H = 34;
/** 两张会话之间、一行之间留的空。 */
export const GAP_X = 96;
export const GAP_Y = 80;
/** 一行最宽多少（画布坐标）：超了换行。三张会话连同各自的 TODO 放得下。 */
const ROW_W = 2320;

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

export function loadLayout(): Layout {
  const layout = read<Layout>("layout", {});
  if (read<number>("cardSize", 0) === CARD_W) return freeForks(layout);
  // 会话卡变大了（只有气泡 → 工位）：会话的位置不动，分叉按新的边重新找地方；自己拖过的跟着边平移。
  const grown = growCards(layout, read<Branches>("branches", {}));
  write("layout", grown.layout);
  write("branches", grown.branches);
  write("cardSize", CARD_W);
  return grown.layout;
}
/** 压在自己会话卡上的分叉去掉（老版本又存过一次）：由 `settle` 重新找地方。没有就原样返回。 */
export function freeForks(layout: Layout): Layout {
  let next = layout;
  for (const [key, at] of Object.entries(layout)) {
    const size = cardSize(layout, key);
    const forks = Object.entries(at.forks ?? {});
    const free = forks.filter(([, f]) => f.x >= size.w || f.y >= size.h);
    if (free.length === forks.length) continue;
    if (next === layout) next = { ...layout };
    next[key] = { ...at, forks: Object.fromEntries(free) };
  }
  return next;
}
/** 老的摆放换到新的会话大小。拉过大小的会话按原来的大小，不用换。 */
export function growCards(layout: Layout, branches: Branches): { layout: Layout; branches: Branches } {
  const stock = (key: string) => layout[key]?.w === undefined && layout[key]?.h === undefined;
  const nextLayout: Layout = Object.fromEntries(Object.keys(layout).map((k) => [k, stock(k) ? dropForks(layout, k)[k] : layout[k]]));
  const nextBranches: Branches = Object.fromEntries(
    Object.entries(branches).map(([k, v]) => {
      const card = k.split("\n").slice(0, 2).join("\n");
      if (!stock(card) || v.x === undefined || v.y === undefined) return [k, v];
      return [k, { ...v, x: v.x + (v.x >= OLD_CARD.w ? CARD_W - OLD_CARD.w : 0), y: v.y + (v.y >= OLD_CARD.h ? CARD_H - OLD_CARD.h : 0) }];
    }),
  );
  return { layout: nextLayout, branches: nextBranches };
}
export const saveLayout = (layout: Layout) => write("layout", layout);

export type Rect = { x: number; y: number; w: number; h: number };
const hits = (a: Rect, b: Rect) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

/**
 * 每张卡的位置：摆过的照旧；没摆过的按行排（一行排满 ROW_W 换行），每张按它自己的占地大小，
 * 不压已经摆好的。结果跟着 `keys` 的顺序和占地走，所以只用来「定一次」（settle、整理），不能每次重画都现算。
 */
export function placeCards(keys: string[], layout: Layout, size: (key: string) => Footprint, extra: Rect[] = []): Map<string, XY> {
  const out = new Map<string, XY>();
  const taken: Rect[] = [...extra];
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

/** 卡片上沿外面那行短名 / 按钮占的高：找空位时算进卡片里。 */
export const LABEL_H = 32;
/** 找空位时留的边：新会话宽一点，分叉出去的小东西挤一点（同一列里的卡本来就只隔 12–14）。 */
const CARD_GAP = 40;
const FORK_GAP = 12;

/**
 * 离 `prefer` 最近、谁也不压的位置（左上角）。候选就是「贴着某个东西的边」那些位置，
 * 所以总能找到；`prefer` 本身空着就用它。
 */
export function nearestFree(prefer: XY, size: Footprint, taken: Rect[], gap: number): XY {
  const free = (x: number, y: number) =>
    !taken.some((t) => x < t.x + t.w + gap && t.x < x + size.w + gap && y < t.y + t.h + gap && t.y < y + size.h + gap);
  if (free(prefer.x, prefer.y)) return prefer;
  // 由近到远试：找到一个之后，比它还远的一整列 / 一整行都不用看了（画布上几百块时也只要几毫秒）。
  const near = (at: number, all: number[]) => [...new Set(all)].sort((a, b) => Math.abs(a - at) - Math.abs(b - at));
  const xs = near(prefer.x, [prefer.x, ...taken.flatMap((t) => [t.x - size.w - gap, t.x + t.w + gap])]);
  const ys = near(prefer.y, [prefer.y, ...taken.flatMap((t) => [t.y - size.h - gap, t.y + t.h + gap])]);
  let best = prefer;
  let dist = Infinity;
  for (const x of xs) {
    if (Math.abs(x - prefer.x) >= dist) break;
    for (const y of ys) {
      const d = Math.hypot(x - prefer.x, y - prefer.y);
      if (d >= dist) break;
      if (!free(x, y)) continue;
      best = { x, y };
      dist = d;
      break;
    }
  }
  return best;
}

/** 新会话想要多大一块地方：自己加右边那列 TODO（上沿的短名算在里面）。 */
export const cardNeed = (size: Footprint): Footprint => ({ w: size.w + LANE_X_GAP + TODO_W, h: size.h });

/** 给一张新会话卡找地方：尽量靠近 `prefer`（卡片左上角）。 */
export function spotFor(prefer: XY, size: Footprint, taken: Rect[]): XY {
  const need = cardNeed(size);
  const at = nearestFree({ x: prefer.x, y: prefer.y - LABEL_H }, { w: need.w, h: need.h + LABEL_H }, taken, CARD_GAP);
  return { x: Math.round(at.x), y: Math.round(at.y + LABEL_H) };
}

/** 分叉出去的一块：默认摆哪（相对会话卡）、多大。 */
export interface Block {
  id: string;
  rect: Rect;
}

/** 画布上一张会话卡：想占多大（第一次定位、整理用）、分叉出去的每一块。 */
export interface SettleCard {
  key: string;
  need: Footprint;
  blocks: Block[];
}

/** 一张会话连同它的分叉都摆在默认位置时占多大（至少留出右边那列 TODO）。 */
export function needOf(size: Footprint, blocks: Block[]): Footprint {
  const alone = settle([{ key: "", need: size, blocks }], { "": { x: 0, y: 0, ...size } })[""].forks ?? {};
  const need = cardNeed(size);
  for (const b of blocks) {
    need.w = Math.max(need.w, alone[b.id].x + b.rect.w);
    need.h = Math.max(need.h, alone[b.id].y + b.rect.h);
  }
  return need;
}

const cardRect = (at: XY, size: Footprint): Rect => ({ x: at.x, y: at.y - LABEL_H, w: size.w, h: size.h + LABEL_H });

/** 画布上现在占着的地方：定好位的会话卡、它们分叉出去的每一块，加上 `extra`（便签）。 */
export function takenRects(cards: SettleCard[], layout: Layout, extra: Rect[] = []): Rect[] {
  const out = [...extra];
  for (const c of cards) {
    const at = layout[c.key];
    if (at?.x === undefined || at.y === undefined) continue;
    out.push(cardRect({ x: at.x, y: at.y }, cardSize(layout, c.key)));
    for (const b of c.blocks) {
      const f = at.forks?.[b.id];
      if (f) out.push({ x: at.x + f.x, y: at.y + f.y, w: b.rect.w, h: b.rect.h });
    }
  }
  return out;
}

/** 放新会话时要避开的：占着的，加上每张会话给右边那列 TODO 留的地方（现在空着，之后会长出来）。 */
export function reservedRects(cards: SettleCard[], layout: Layout, extra: Rect[] = []): Rect[] {
  const out = takenRects(cards, layout, extra);
  for (const c of cards) {
    const at = layout[c.key];
    if (at?.x !== undefined && at.y !== undefined) out.push(cardRect({ x: at.x, y: at.y }, cardNeed(cardSize(layout, c.key))));
  }
  return out;
}

/**
 * 给还没定位的会话和分叉各定一个位置；定过的一律不动（不管 `cards` 换成什么顺序、占地变多大）。
 * 都定过了就原样返回同一个对象。
 * - 会话：给了 `prefer`（正在看的地方）就放它旁边，没给就按行排；被占了找最近的空位；
 * - 分叉：默认位置，被别的卡占了就找最近的空位——让路的是新来的，不是已经摆好的卡。
 */
export function settle(cards: SettleCard[], layout: Layout, extra: Rect[] = [], prefer: XY | null = null): Layout {
  const fresh = cards.filter((c) => layout[c.key]?.x === undefined || layout[c.key]?.y === undefined);
  const unsettled = (c: SettleCard) => c.blocks.filter((b) => !layout[c.key]?.forks?.[b.id]);
  if (!fresh.length && !cards.some((c) => unsettled(c).length)) return layout;
  const next: Layout = { ...layout };
  const taken = takenRects(cards, layout, extra);
  if (fresh.length) {
    const need = new Map(cards.map((c) => [c.key, c.need]));
    const grid = prefer ? null : placeCards(cards.map((c) => c.key), layout, (k) => need.get(k)!);
    // 同一批新来的互相留出想要的地方（不只是卡片本身）。
    const reserved = reservedRects(cards, layout, extra);
    for (const c of fresh) {
      const g = prefer ?? grid!.get(c.key)!;
      const h = c.need.h + LABEL_H;
      const at = nearestFree({ x: g.x, y: g.y - LABEL_H }, { w: c.need.w, h }, reserved, CARD_GAP);
      reserved.push({ ...at, w: c.need.w, h });
      const pos = { x: Math.round(at.x), y: Math.round(at.y + LABEL_H) };
      next[c.key] = { ...next[c.key], ...pos };
      taken.push(cardRect(pos, cardSize(layout, c.key)));
    }
  }
  for (const c of cards) {
    const at = next[c.key] as XY;
    for (const b of unsettled(c)) {
      const p = nearestFree({ x: at.x + b.rect.x, y: at.y + b.rect.y }, b.rect, taken, FORK_GAP);
      taken.push({ ...p, w: b.rect.w, h: b.rect.h });
      next[c.key] = { ...next[c.key], forks: { ...next[c.key].forks, [b.id]: { x: Math.round(p.x - at.x), y: Math.round(p.y - at.y) } } };
    }
  }
  return next;
}

/** 除了 `key` 自己，画布上占着的地方。 */
const othersOf = (cards: SettleCard[], layout: Layout, key: string, extra: Rect[]) =>
  takenRects(
    cards.filter((c) => c.key !== key),
    layout,
    extra,
  );

/**
 * 又回到画布上的会话（移出过、放回来）：原来的位置空着就回原位；这段时间被别的占了，
 * 就当没定过位，由 `settle` 另找地方。都不用挪就原样返回。
 */
export function reseat(cards: SettleCard[], layout: Layout, back: string[], extra: Rect[] = []): Layout {
  let next = layout;
  for (const key of back) {
    const at = next[key];
    if (at?.x === undefined || at.y === undefined) continue;
    const me = cardRect({ x: at.x, y: at.y }, cardSize(next, key));
    if (!othersOf(cards, next, key, extra).some((t) => hits(me, t))) continue;
    next = { ...next, [key]: sizeOnly(at) };
  }
  return next;
}

/** 只留拉过的大小：位置和分叉都重新定。 */
const sizeOnly = ({ w, h }: Layout[string]): Layout[string] => ({ ...(w !== undefined ? { w } : {}), ...(h !== undefined ? { h } : {}) });

/** 分叉重新找地方（拖走了会话、归位）：清掉定过的位置，由 `settle` 从默认位置重新来。 */
export function dropForks(layout: Layout, key: string): Layout {
  if (!layout[key]?.forks) return layout;
  const { forks: _forks, ...rest } = layout[key];
  return { ...layout, [key]: rest };
}

/**
 * 拉大小：右边、下面的分叉跟着边走；压住的邻居往右让开；挪完还压着别人的分叉重新找空位。
 */
export function resizeTo(cards: SettleCard[], layout: Layout, key: string, box: Rect, extra: Rect[] = []): Layout {
  const was = cardSize(layout, key);
  const forks = Object.fromEntries(
    Object.entries(layout[key]?.forks ?? {}).map(([id, f]) => [
      id,
      { x: f.x + (f.x >= was.w ? box.w - was.w : 0), y: f.y + (f.y >= was.h ? box.h - was.h : 0) },
    ]),
  );
  const grown: Layout = { ...layout, [key]: { ...layout[key], ...box, forks } };
  // 右边那列 TODO 也算它的地方：邻居一次让够，不用再挪第二回。
  const next = resolveCollisions(
    cards.map((c) => c.key),
    grown,
    (k) => (k === key && forks.todos ? cardNeed(box) : cardSize(grown, k)),
    key,
  );
  return cards.reduce((acc, c) => (acc[c.key] === layout[c.key] ? acc : unblock(cards, acc, c, extra)), next);
}

/** 一张会话压着别人的分叉：清掉，由 `settle` 重新找空位。 */
function unblock(cards: SettleCard[], layout: Layout, card: SettleCard, extra: Rect[]): Layout {
  const at = layout[card.key];
  if (!at?.forks || at.x === undefined || at.y === undefined) return layout;
  const others = othersOf(cards, layout, card.key, extra);
  const blocked = card.blocks.filter((b) => {
    const f = at.forks![b.id];
    return !!f && others.some((t) => hits({ x: at.x! + f.x, y: at.y! + f.y, w: b.rect.w, h: b.rect.h }, t));
  });
  if (!blocked.length) return layout;
  const ids = new Set(blocked.map((b) => b.id));
  return { ...layout, [card.key]: { ...at, forks: Object.fromEntries(Object.entries(at.forks).filter(([id]) => !ids.has(id))) } };
}

/** 把 `from` 里定过、`base` 里还没有的位置补进来（`base` 有的不改）。没有可补的就返回 `base` 本身。 */
export function fillLayout(base: Layout, from: Layout): Layout {
  let next = base;
  for (const [k, f] of Object.entries(from)) {
    const b = base[k];
    if (b === f) continue;
    const placed = b?.x !== undefined && b.y !== undefined;
    const forks = Object.entries(f.forks ?? {}).filter(([id]) => !b?.forks?.[id]);
    if ((placed || f.x === undefined) && !forks.length) continue;
    if (next === base) next = { ...base };
    next[k] = { ...b, ...(placed ? {} : { x: f.x, y: f.y }), ...(forks.length ? { forks: { ...b?.forks, ...Object.fromEntries(forks) } } : {}) };
  }
  return next;
}

/** 按现在在画布上的样子排先后（从上到下、从左到右）：整理时照这个顺序排，不会互相调换。 */
export function readingOrder(keys: string[], layout: Layout): string[] {
  const row = (k: string) => Math.round((layout[k]?.y ?? 0) / CARD_H);
  return [...keys].sort((a, b) => row(a) - row(b) || (layout[a]?.x ?? 0) - (layout[b]?.x ?? 0));
}

/** 整理全部：保留拉过的大小，位置按阅读顺序重新排紧，分叉回默认位置（由 `settle` 重新定）。 */
export function tidyAll(keys: string[], layout: Layout, size: (key: string) => Footprint, extra: Rect[] = []): Layout {
  const next: Layout = { ...layout };
  for (const k of keys) next[k] = sizeOnly(layout[k] ?? {});
  const at = placeCards(readingOrder(keys, layout), next, size, extra);
  for (const k of keys) next[k] = { ...next[k], ...at.get(k)! };
  return next;
}

/**
 * 仅重排选中的一批会话：从它们当前包围盒的左上角出发紧凑排开，避开 `others`（没选中的卡片、分叉、便签），保留大小。
 */
export function tidySelection(selectedKeys: string[], layout: Layout, size: (key: string) => Footprint, others: Rect[]): Layout {
  const taken: Rect[] = [...others];
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  for (const k of selectedKeys) {
    const at = layout[k];
    if (at?.x === undefined || at.y === undefined) continue;
    minX = Math.min(minX, at.x);
    minY = Math.min(minY, at.y);
    maxX = Math.max(maxX, at.x + size(k).w);
  }
  if (!Number.isFinite(minX)) return layout;
  const limitX = Math.max(minX + ROW_W, maxX);
  let x = minX;
  let y = minY;
  let rowH = 0;
  const next: Layout = { ...layout };
  for (const k of readingOrder(selectedKeys, layout)) {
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
    // 挪了地方：分叉重新找空位。
    next[k] = { ...sizeOnly(next[k] ?? {}), x: Math.round(x), y: Math.round(y) };
    taken.push({ x, y, w: f.w, h: f.h });
    x += f.w + GAP_X;
    rowH = Math.max(rowH, f.h);
  }
  return next;
}

/**
 * 碰撞轻推避让：用户把 anchorKey 拉大、压住了邻居时，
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
    // 上沿的短名也算它的地方：不然下面那张会被压住一截。
    rects.set(k, { x: p.x, y: p.y - LABEL_H, w: f.w, h: f.h + LABEL_H });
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
        next[k] = { ...next[k], x: cur.x, y: cur.y + LABEL_H };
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

// ---- 工作台视图状态持久化（视口、开着的 MCP App 面板、小地图、HUD 收起） ----

/** 上次看到哪、放多大；没自己动过视口（一直看全景）是 `null`。 */
export type View = { x: number; y: number; zoom: number };
/** 右侧面板那一栏拖过的比例（左边占多少）；没拖过按窗口宽度算（side.ts 的 sideWidth）。 */
export const loadSideRatio = (): number | null => read<number | null>("side", null);
export const saveSideRatio = (ratio: number | null) => write("side", ratio);

export const loadView = (): View | null => read<View | null>("view", null);
export const saveView = (view: View | null) => write("view", view);

export const loadOpened = (): Record<string, string[]> => read<Record<string, string[]>>("opened", {});
export const saveOpened = (opened: Record<string, string[]>) => write("opened", opened);

export const loadMinimap = (): boolean => read<boolean>("minimap", false);
export const saveMinimap = (on: boolean) => write("minimap", on);

export const loadHudCollapsed = (): boolean => read<boolean>("hudCollapsed", false);
export const saveHudCollapsed = (collapsed: boolean) => write("hudCollapsed", collapsed);
