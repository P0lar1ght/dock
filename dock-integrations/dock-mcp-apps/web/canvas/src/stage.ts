// 舞台：把某一刻的板画出来。回放、导出视频、平时看板都是它 —— 同一套笔画，三处看到的是同一份画面。
//
// 画的是「画布坐标」里的东西；镜头（cam）把它们换到屏幕上。不碰 Excalidraw，也不管时间从哪来。

import {
  Pen, boil, clamp, drawBubble, drawFx, drawProp, hash, isFx, isMood, isMotion, isProp, mix, movedBy, noise, paint, propSize, propState, reveal, smooth, spring,
  type BubbleKind, type Mark, type Moved, type Pt,
} from "dock-core/sketch";
import { actorBox, actorMarks, backdropMarks, castOf, dyeIn, isNightPlace, propMarks } from "./actors.ts";
import { drawInk, drawText, inkOf, measure, night, textInk, textTip, tipOf, HAND_FONT, type P } from "./shapes.ts";
import { minJerk, pointAt, type Pt as Point } from "./motion.ts";
import { actorOf, backdropOf, boxOf, propOf, type ActiveCue, type Cam, type El, type Live, type Rect, type Speaking } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
type Ctx = CanvasRenderingContext2D;

// ---- 图片（公式、内联 SVG、粘贴的照片）----

export class ImageBank {
  private map = new Map<string, { img: HTMLImageElement; ready: boolean; svg: boolean }>();
  private onLoad: () => void;
  constructor(onLoad: () => void = () => {}) {
    this.onLoad = onLoad;
  }
  add(files: Record<string, any> | readonly Record<string, any>[]): void {
    for (const f of Array.isArray(files) ? files : Object.values(files ?? {})) {
      if (!f?.id || !f.dataURL || this.map.has(f.id)) continue;
      const img = new Image();
      const entry = { img, ready: false, svg: String(f.mimeType ?? "").includes("svg") };
      this.map.set(f.id, entry);
      img.onload = () => {
        entry.ready = true;
        this.onLoad();
      };
      img.src = f.dataURL;
    }
  }
  get(id: string | null | undefined) {
    const e = id ? this.map.get(id) : undefined;
    return e?.ready ? e : null;
  }
  /** 都能画了（导出前等一下）。 */
  async ready(): Promise<void> {
    await Promise.all([...this.map.values()].map((e) => e.img.decode().then(() => void (e.ready = true)).catch(() => {})));
  }
}

export interface StageInput {
  width: number;
  height: number;
  cam: Cam;
  /** 活的东西的时钟（秒）。 */
  clock: number;
  /** 演到第几秒（停着等的时候 `clock` 还在走，这个不动）；不给就是 `clock`。 */
  now?: number;
  elements: readonly El[];
  live?: ReadonlyMap<string, Live>;
  cues?: readonly ActiveCue[];
  speaking?: Speaking | null;
  images: ImageBank;
  /** 深色主题：纸是黑的，线条和字换成浅色；人物、物件、布景保持本来的颜色，外面描一圈浅边。 */
  dark?: boolean;
  /** 减少动效：人物静止。 */
  still?: boolean;
  /** 平时看板：人物一直活着，挥手之类隔一阵再来。 */
  loop?: boolean;
  /** 背景铺满到框外（播放、出片）；平时看板只在自己的框里，像一格漫画。 */
  bleed?: boolean;
  /** 大家的目光往哪看。 */
  look?: Point | null;
  skip?: ReadonlySet<string>;
  /** 主持正从大家身后走过：画在布景和字的上面、人和东西的下面（在屏幕坐标里画）。 */
  behind?: () => void;
  /** 这一场从头到尾放过哪些物件：布景自带的同一样（太阳、月亮）一直让位，不会中途消失。不给就看眼前台上有什么。 */
  placed?: (scene: string) => ReadonlySet<string>;
}

const center = (r: Rect): Point => ({ x: r.x + r.width / 2, y: r.y + r.height / 2 });
const parentId = (e: El): string | null => (typeof e.containerId === "string" && e.containerId) || (typeof e.customData?.dockStampPart === "string" ? e.customData.dockStampPart : null);

export const viewRect = (i: Pick<StageInput, "width" | "height" | "cam">): Rect => ({ x: i.cam.cx - i.width / 2 / i.cam.zoom, y: i.cam.cy - i.height / 2 / i.cam.zoom, width: i.width / i.cam.zoom, height: i.height / i.cam.zoom });
const meets = (a: Rect, b: Rect, m: number) => a.x - m < b.x + b.width && a.x + a.width + m > b.x && a.y - m < b.y + b.height && a.y + a.height + m > b.y;

/** 人 / 物件在板上的落脚点和大小。 */
export function standOf(e: El): { x: number; y: number; k: number } {
  const spec = actorOf(e);
  if (spec) {
    const h = Math.abs(e.height);
    return { x: e.x + e.width / 2, y: e.y + h * (1 - 0.03 / 1.138), k: h / (220 * 1.138 * actorBox(spec).size) };
  }
  const p = propOf(e)!;
  const size = isProp(p.kind) ? propSize(p.kind) : { w: 100, h: 100 };
  const h = Math.abs(e.height);
  return { x: e.x + e.width / 2, y: e.y + h / 1.03, k: h / (size.h * 1.03) };
}

/** 每个人身上的点（画布坐标）：气泡尾巴、目光、手递东西用。画的时候顺手记下来。 */
export interface Body { head: Point; top: Point; mouth: Point; hand: Point; headR: number }

export function gazeTo(from: Point, to: Point | null | undefined, clock: number, id: number): Pt {
  if (!to) return [noise(clock * 0.35, id) * 0.7, noise(clock * 0.31, id + 50) * 0.35];
  const [dx, dy] = [to.x - from.x, to.y - from.y];
  const d = Math.hypot(dx, dy) || 1;
  const k = Math.min(1, d / 160) / d;
  return [dx * k, dy * k];
}

const OUT = (u: number) => 1 - (1 - clamp(u)) ** 3;
/** 登场 / 退场的整体变化：以脚底（或中心）为支点。 */
function staging(l: Live, box: Rect): Moved & { alpha: number } {
  const m = { x: 0, y: 0, sx: 1, sy: 1, rot: 0, alpha: 1 };
  if (l.enter) {
    const u = l.enter.u;
    if (l.enter.how === "pop") {
      const k = Math.max(0.01, spring(u, 0.5));
      return { ...m, sx: k, sy: k, alpha: Math.min(1, u * 6) };
    }
    if (l.enter.how === "drop") {
      const land = 0.42;
      if (u < land) return { ...m, y: -(1 - (u / land) ** 2) * Math.max(260, box.height * 1.6), sy: 1.06, sx: 0.96, alpha: Math.min(1, u * 8) };
      const v = (u - land) / (1 - land);
      const q = Math.sin(v * Math.PI * 2.5) * (1 - v) ** 2 * 0.2;
      return { ...m, sy: 1 - q, sx: 1 + q * 0.8, y: -Math.abs(Math.sin(v * Math.PI * 1.5)) * (1 - v) * 14 };
    }
    if (l.enter.how === "grow") return { ...m, sy: Math.max(0.01, spring(u, 0.4)), sx: mix(0.6, 1, OUT(u * 1.6)) };
    if (l.enter.how === "fly") {
      const k = OUT(u);
      return { ...m, x: -(1 - k) * 620, y: -Math.sin(k * Math.PI) * 120 - (1 - k) * 160, rot: (1 - k) * -28, alpha: Math.min(1, u * 5) };
    }
    return { ...m, alpha: smooth(u) };
  }
  if (l.exit) {
    const u = l.exit.u;
    if (l.exit.how === "pop") {
      const k = Math.max(0.01, 1 + Math.sin(Math.min(1, u * 2.4) * Math.PI) * 0.12 - smooth((u - 0.3) / 0.7));
      return { ...m, sx: k, sy: k };
    }
    if (l.exit.how === "poof") {
      const k = Math.max(0.01, 1 - smooth(u * 2.6));
      return { ...m, sx: k, sy: k, alpha: 1 - smooth(u * 2.4) };
    }
    if (l.exit.how === "fly") return { ...m, x: u * u * 520, y: -u * u * 460, rot: u * 34, alpha: 1 - smooth((u - 0.6) / 0.4) };
    if (l.exit.how === "fade") return { ...m, alpha: 1 - smooth(u) };
  }
  return m;
}

function motionOf(l: Live | undefined, box: Rect, still: boolean): Moved | null {
  if (!l?.motions?.length || still) return null;
  const m: Moved = { x: 0, y: 0, sx: 1, sy: 1, rot: 0 };
  const px = clamp(box.height / 190, 0.35, 1.6);
  for (const { kind, u, t } of l.motions) {
    const v = kind === "pulse" ? { ...m, x: 0, y: 0, rot: 0, sx: 1 + Math.sin(u * Math.PI) * 0.14, sy: 1 + Math.sin(u * Math.PI) * 0.14 } : isMotion(kind) ? movedBy(kind, u, t) : null;
    if (!v) continue;
    m.x += v.x * px;
    m.y += v.y * px;
    m.sx *= v.sx;
    m.sy *= v.sy;
    m.rot += v.rot;
  }
  return m;
}

function applyMoved(ctx: Ctx, m: Moved, pivot: Point): void {
  ctx.translate(pivot.x + m.x, pivot.y + m.y);
  if (m.rot) ctx.rotate((m.rot * Math.PI) / 180);
  ctx.scale(m.sx, m.sy);
  ctx.translate(-pivot.x, -pivot.y);
}

// ---- 蒙版：涂出来（公式、图片）、擦掉 ----

let scratch: HTMLCanvasElement | null = null;
/** 来回涂的路线：一行一行，像拿粗笔刷。 */
function scribble(b: Rect): { pts: P[]; w: number } {
  const rows = clamp(Math.round(b.height / 90), 1, 7);
  const w = (b.height / rows) * 1.5 + 8;
  const pts: P[] = [];
  for (let i = 0; i <= rows * 2; i++) {
    const y = b.y + (b.height * (i + 0.5)) / (rows * 2 + 1);
    pts.push(rows === 1 ? [b.x - w * 0.3 + ((b.width + w * 0.6) * i) / 2, b.y + b.height / 2] : [i % 2 ? b.x + b.width + 8 : b.x - 8, y]);
  }
  return { pts, w };
}
const along = (pts: readonly P[], u: number): P[] => {
  let total = 0;
  for (let i = 1; i < pts.length; i++) total += Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
  let left = clamp(u) * total;
  const out: P[] = [pts[0]];
  for (let i = 1; i < pts.length && left > 0; i++) {
    const d = Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]) || 1e-6;
    const k = Math.min(1, left / d);
    out.push([mix(pts[i - 1][0], pts[i][0], k), mix(pts[i - 1][1], pts[i][1], k)]);
    left -= d;
  }
  return out;
};

/** 在一张离屏画布上画 `draw`，按涂抹的进度留下（`keep`）或擦掉，再贴回来。 */
function masked(ctx: Ctx, box: Rect, u: number, keep: boolean, draw: (c: Ctx) => void): void {
  const m = ctx.getTransform();
  const pad = 30;
  const corners = [[box.x - pad, box.y - pad], [box.x + box.width + pad, box.y - pad], [box.x - pad, box.y + box.height + pad], [box.x + box.width + pad, box.y + box.height + pad]].map(([x, y]) => [m.a * x + m.c * y + m.e, m.b * x + m.d * y + m.f]);
  const x0 = Math.floor(clamp(Math.min(...corners.map((c) => c[0])), 0, ctx.canvas.width));
  const y0 = Math.floor(clamp(Math.min(...corners.map((c) => c[1])), 0, ctx.canvas.height));
  const w = Math.ceil(clamp(Math.max(...corners.map((c) => c[0])), 0, ctx.canvas.width)) - x0;
  const h = Math.ceil(clamp(Math.max(...corners.map((c) => c[1])), 0, ctx.canvas.height)) - y0;
  if (w <= 0 || h <= 0) return;
  scratch ??= document.createElement("canvas");
  if (scratch.width < w) scratch.width = w;
  if (scratch.height < h) scratch.height = h;
  const c = scratch.getContext("2d")!;
  c.setTransform(1, 0, 0, 1, 0, 0);
  c.globalCompositeOperation = "source-over";
  c.globalAlpha = 1;
  c.clearRect(0, 0, w, h);
  c.setTransform(m.a, m.b, m.c, m.d, m.e - x0, m.f - y0);
  c.save();
  draw(c);
  c.restore();
  const s = scribble(box);
  const pts = along(s.pts, u);
  c.globalAlpha = 1;
  c.globalCompositeOperation = keep ? "destination-in" : "destination-out";
  c.lineWidth = s.w;
  c.lineCap = "round";
  c.lineJoin = "round";
  c.strokeStyle = "#000";
  c.beginPath();
  pts.forEach(([x, y], i) => (i ? c.lineTo(x, y) : c.moveTo(x, y)));
  if (pts.length < 2) c.lineTo(pts[0][0] + 0.1, pts[0][1]);
  c.stroke();
  c.globalCompositeOperation = "source-over";
  ctx.save();
  ctx.setTransform(1, 0, 0, 1, 0, 0);
  ctx.drawImage(scratch, 0, 0, w, h, x0, y0, w, h);
  ctx.restore();
}

// ---- 笔尖 ----

/** 这个元素画到 `u` 时笔尖在哪（画布坐标）。主持的小人、大家的目光跟着它。 */
export function penAt(e: El, u: number, clock = 0): Point {
  const box = boxOf(e);
  const actor = actorOf(e);
  if (actor || propOf(e)) {
    const { x, y, k } = standOf(e);
    const marks = actor ? actorMarks(castOf(e.id, actor, undefined, { still: true }), 1).marks : propMarks(e.id, propOf(e)!, { t: clock, still: true });
    const tip = reveal(marks, u).tip ?? [0, -40];
    return { x: x + tip[0] * k, y: y + tip[1] * k };
  }
  if (e.type === "image") {
    const p = along(scribble(box).pts, u);
    const [x, y] = p[p.length - 1];
    return { x: clamp(x, box.x, box.x + box.width), y };
  }
  const local = e.type === "text" ? textTip(textInk(e), u) : inkOf(e) ? tipOf(inkOf(e)!, u) : ([e.width / 2, e.height / 2] as P);
  const a = typeof e.angle === "number" ? e.angle : 0;
  if (!a) return { x: e.x + local[0], y: e.y + local[1] };
  const c = center(box);
  const [dx, dy] = [e.x + local[0] - c.x, e.y + local[1] - c.y];
  return { x: c.x + dx * Math.cos(a) - dy * Math.sin(a), y: c.y + dx * Math.sin(a) + dy * Math.cos(a) };
}

// ---- 一个元素 ----

/** 深色主题里人物外面那圈边。 */
export const HALO = { color: "#efe9dc", w: 3.4 };
const pictures = new WeakMap<StageInput, El[]>();
/** 这个元素画在哪张布景（一张完整的彩色画）里。 */
function pictureOf(e: El, i: StageInput): string | null {
  let all = pictures.get(i);
  if (!all) pictures.set(i, (all = i.elements.filter((b) => !b.isDeleted && isPicture(backdropOf(b)))));
  if (!all.length) return null;
  const c = center(boxOf(e));
  const b = all.find((b) => c.x >= b.x && c.x <= b.x + b.width && c.y >= b.y && c.y <= b.y + b.height);
  return b ? backdropOf(b) : null;
}
/** 底是黑的：直接画在黑纸上，或者画在夜晚、太空里。白天的布景在深色主题里也不变。 */
function onNight(e: El, i: StageInput): boolean {
  const pic = pictureOf(e, i);
  return pic ? isNightPlace(pic) : !!i.dark;
}
/** 布景上的字外面垫一圈：浅的垫白，黑的垫夜色。写在框里的不用。 */
function rimOf(e: El, i: StageInput, all: ReadonlyMap<string, El>): string | undefined {
  const box = e.containerId ? all.get(e.containerId) : undefined;
  if (box && box.type !== "arrow" && box.type !== "line") return undefined;
  const pic = pictureOf(e, i);
  return !pic ? undefined : isNightPlace(pic) ? "rgba(25, 28, 54, 0.82)" : "rgba(255, 255, 255, 0.82)";
}
/** 台上另外放了哪些物件。 */
function placedIn(e: El, i: StageInput): ReadonlySet<string> {
  const id = e.customData?.dockScene?.id;
  if (i.placed && typeof id === "string") return i.placed(id);
  const out = new Set<string>();
  for (const x of i.elements) {
    const kind = x.isDeleted ? undefined : propOf(x)?.kind;
    if (!kind) continue;
    const c = center(boxOf(x));
    if (c.x >= e.x && c.x <= e.x + e.width && c.y >= e.y && c.y <= e.y + e.height) out.add(kind);
  }
  return out;
}
/** 白纸：淡淡的方格，底下一条桌边，人不至于站在半空里。 */
function sheet(ctx: Ctx, tint: (c: string) => string): void {
  const [L, R, T, B] = [-400, 2000, -200, 1100];
  ctx.lineWidth = 1.6;
  ctx.strokeStyle = tint("#e9eef3");
  ctx.beginPath();
  for (let x = L; x <= R; x += 80) { ctx.moveTo(x, T); ctx.lineTo(x, 790); }
  for (let y = T; y <= 790; y += 80) { ctx.moveTo(L, y); ctx.lineTo(R, y); }
  ctx.stroke();
  ctx.fillStyle = tint("#f6f0e4");
  ctx.fillRect(L, 790, R - L, B - 790);
  const p = new Pen(7, 3, 0.8);
  p.curve(Array.from({ length: 15 }, (_, i): Pt => [L + ((R - L) * i) / 14, 790 + noise(i * 0.7, 4) * 3]), { ink: tint("#d9cdb8"), w: 3 });
  paint(ctx as never, p.marks);
}
export const isPicture = (place: string | null | undefined): boolean => !!place && place !== "paper";
const flips = new WeakMap<HTMLImageElement, HTMLCanvasElement>();
/** 公式、线稿这类矢量图反个色（画一次记着）。 */
function flipped(img: HTMLImageElement, w: number, h: number): CanvasImageSource {
  const known = flips.get(img);
  if (known) return known;
  const k = Math.min(4, 1600 / Math.max(w, h, 1));
  const c = document.createElement("canvas");
  c.width = Math.max(1, Math.round(w * k));
  c.height = Math.max(1, Math.round(h * k));
  const g = c.getContext("2d")!;
  g.drawImage(img, 0, 0, c.width, c.height);
  g.globalCompositeOperation = "difference";
  g.fillStyle = "#ededed";
  g.fillRect(0, 0, c.width, c.height);
  g.globalCompositeOperation = "destination-in";
  g.drawImage(img, 0, 0, c.width, c.height);
  flips.set(img, c);
  return c;
}

function drawElement(ctx: Ctx, e: El, l: Live | undefined, i: StageInput, bodies: Map<string, Body>, all: ReadonlyMap<string, El>): void {
  const box = boxOf(e);
  const pid = parentId(e);
  const parent = pid ? all.get(pid) : undefined;
  const pl = parent ? i.live?.get(parent.id) : undefined;
  const alive = !!actorOf(e) || !!propOf(e);
  ctx.save();
  // 动作：跟着自己，也跟着父元素（框动，里面的字一起动）。
  for (const [who, live] of [[parent, pl], [e, l]] as const) {
    const b = who ? boxOf(who) : box;
    const m = who ? motionOf(live, b, !!i.still) : null;
    if (m) applyMoved(ctx, m, who && (actorOf(who) || propOf(who)) ? { x: b.x + b.width / 2, y: b.y + b.height } : center(b));
  }
  const st = l ? staging(l, box) : null;
  if (st) applyMoved(ctx, st, alive || l?.enter?.how === "grow" || l?.enter?.how === "drop" ? { x: box.x + box.width / 2, y: box.y + box.height } : center(box));
  const alpha = clamp((typeof e.opacity === "number" ? e.opacity : 100) / 100) * (st?.alpha ?? 1);
  if (alpha > 0.003) {
    const erase = l?.exit?.how === "erase";
    if (erase) masked(ctx, box, l!.exit!.u, false, (c) => { c.globalAlpha = alpha; body(c, e, l, i, bodies, all); });
    else {
      ctx.globalAlpha = alpha;
      body(ctx, e, l, i, bodies, all);
    }
  }
  ctx.restore();
  if (l?.exit?.how === "poof") {
    const p = new Pen(3 + boil(i.clock), 3);
    const c = center(box);
    p.at(c.x, c.y, () => drawFx(p, "poof", l.exit!.u, i.clock, Math.max(40, Math.min(box.width, box.height) * 0.6)));
    paint(ctx, p.marks);
  }
}

function body(ctx: Ctx, e: El, l: Live | undefined, i: StageInput, bodies: Map<string, Body>, all: ReadonlyMap<string, El>): void {
  const u = l?.draw;
  const actor = actorOf(e);
  if (actor) {
    const { x, y, k } = standOf(e);
    const live = l?.actor;
    const talking = live && live.line !== null && i.speaking?.who === e.id;
    const from = { x, y: y - 170 * k };
    // 还在画的人是静止的线稿：画完了才活过来（penAt 按同一份线稿算笔尖）。
    const state = castOf(e.id, actor, u === undefined ? live : undefined, { gaze: i.still ? undefined : gazeTo(from, talking && !i.look ? null : i.look, i.clock, hash(e.id)), text: talking ? i.speaking!.text : undefined, still: i.still || u !== undefined, loop: i.loop });
    const { marks, at } = actorMarks(state, u !== undefined ? 1 : i.clock);
    const dir = live && actor.flip === undefined && Math.abs(live.dir) < 1 ? mix(0.55, 1, Math.abs(live.dir)) : 1;
    ctx.translate(x, y);
    ctx.scale(k * dir, k);
    paint(ctx as never, u === undefined ? marks : reveal(marks, u).marks, onNight(e, i) ? { halo: HALO } : {});
    const put = (p: Pt): Point => ({ x: x + p[0] * k * dir, y: y + p[1] * k });
    bodies.set(e.id, { head: put(at.head), top: put(at.top), mouth: put(at.mouth), hand: put(at.handA), headR: at.headR * k });
    return;
  }
  const prop = propOf(e);
  if (prop) {
    const { x, y, k } = standOf(e);
    const talking = i.speaking?.who === e.id;
    const marks = propMarks(e.id, prop.color ? prop : { ...prop, color: dyeIn(pictureOf(e, i), prop.kind) }, { t: i.clock, still: i.still || u !== undefined, talk: talking ? i.speaking!.level : 0, gaze: prop.mood ? gazeTo({ x, y: y - e.height / 2 }, i.look, i.clock, hash(e.id)) : undefined });
    ctx.translate(x, y);
    // 有脸的东西也是活的：呼吸，说话时一鼓一鼓。
    const puff = prop.mood && !i.still && u === undefined ? Math.sin(i.clock * 2.3 + (hash(e.id) % 7)) * 0.012 + (talking ? i.speaking!.level * 0.045 : 0) : 0;
    if (puff) ctx.rotate(noise(i.clock * 0.6, hash(e.id) % 97) * (talking ? 0.05 : 0.02));
    ctx.scale((prop.flip ? -k : k) * (1 - puff), k * (1 + puff));
    paint(ctx as never, u === undefined ? marks : reveal(marks, u).marks, onNight(e, i) ? { halo: HALO } : {});
    const c = center(boxOf(e));
    bodies.set(e.id, { head: c, top: { x: c.x, y: e.y }, mouth: c, hand: c, headR: Math.min(e.width, e.height) / 3 });
    return;
  }
  const place = backdropOf(e);
  const tint = place ? (i.dark ? night : (c: string) => c) : onNight(e, i) ? night : (c: string) => c;
  if (place) {
    ctx.save();
    if (!i.bleed) {
      ctx.beginPath();
      ctx.roundRect(e.x, e.y, e.width, e.height, 22);
      if (place === "paper") {
        ctx.fillStyle = tint("#ffffff");
        ctx.fill();
      }
      ctx.clip();
    }
    ctx.translate(e.x, e.y);
    ctx.scale(e.width / 1600, e.height / 900);
    if (place === "paper") sheet(ctx, tint);
    else paint(ctx as never, backdropMarks(place, i.still ? 2 : i.clock, placedIn(e, i)));
    ctx.restore();
    if (!i.bleed) {
      // 看板时一场就是一格漫画：描一圈边，左上角写着这一场叫什么。
      const p = new Pen(7, 3.2, 0.9);
      const [x, y, w, h, r] = [e.x, e.y, e.width, e.height, 22];
      p.curve([[x + r, y], [x + w / 2, y + 1.5], [x + w - r, y], [x + w - r * 0.3, y + r * 0.3], [x + w, y + r], [x + w - 1.5, y + h / 2], [x + w, y + h - r], [x + w - r * 0.3, y + h - r * 0.3], [x + w - r, y + h], [x + w / 2, y + h - 1.5], [x + r, y + h], [x + r * 0.3, y + h - r * 0.3], [x, y + h - r], [x + 1.5, y + h / 2], [x, y + r], [x + r * 0.3, y + r * 0.3], [x + r, y]], { ink: tint("#343a40") });
      paint(ctx as never, p.marks);
      const title = e.customData?.dockScene?.title;
      if (typeof title === "string" && title) {
        ctx.font = `38px ${HAND_FONT}`;
        ctx.fillStyle = tint("#495057");
        ctx.textBaseline = "alphabetic";
        ctx.fillText(title, e.x + 10, e.y - 18, e.width - 20);
      }
    }
    return;
  }
  const angle = typeof e.angle === "number" ? e.angle : 0;
  if (angle) {
    const c = center(boxOf(e));
    ctx.translate(c.x, c.y);
    ctx.rotate(angle);
    ctx.translate(-c.x, -c.y);
  }
  if (e.type === "image") {
    const img = i.images.get(e.fileId);
    const put = (c: Ctx) => {
      if (!img) return;
      const src = img.svg && tint === night ? flipped(img.img, e.width, e.height) : img.img;
      const [fx, fy] = Array.isArray(e.scale) ? [e.scale[0] < 0, e.scale[1] < 0] : [false, false];
      c.translate(e.x + (fx ? e.width : 0), e.y + (fy ? e.height : 0));
      c.scale(fx ? -1 : 1, fy ? -1 : 1);
      if (e.crop && src === img.img) c.drawImage(img.img, e.crop.x, e.crop.y, e.crop.width, e.crop.height, 0, 0, e.width, e.height);
      else c.drawImage(src, 0, 0, e.width, e.height);
    };
    if (u !== undefined) masked(ctx, boxOf(e), u, true, put);
    else put(ctx);
    return;
  }
  if (e.type === "embeddable" || e.type === "iframe" || e.type === "frame" || e.type === "magicframe") {
    if (e.type === "frame" || e.type === "magicframe") {
      ctx.strokeStyle = "#bbb";
      ctx.lineWidth = 2 / i.cam.zoom;
      ctx.beginPath();
      ctx.roundRect(e.x, e.y, e.width, e.height, 8 / i.cam.zoom);
      ctx.stroke();
    }
    return;
  }
  if (e.type === "text") {
    ctx.translate(e.x, e.y);
    drawText(ctx, textInk(e), u ?? 1, tint, rimOf(e, i, all));
    return;
  }
  const ink = inkOf(e);
  if (!ink) return;
  if (e.type === "arrow" || e.type === "line") {
    // 箭头上有标签：线在标签那里断开。
    const label = (e.boundElements as { type: string; id: string }[] | null)?.find((b) => b.type === "text");
    const t = label ? all.get(label.id) : undefined;
    if (t && String(t.text ?? "").length) {
      const b = boxOf(t);
      ctx.beginPath();
      ctx.rect(-1e6, -1e6, 2e6, 2e6);
      ctx.rect(b.x - 5, b.y - 2, b.width + 10, b.height + 4);
      ctx.clip("evenodd");
    }
  }
  ctx.translate(e.x, e.y);
  drawInk(ctx, ink, u ?? 1, tint);
}

// ---- 气泡 ----

export interface BubbleSpec { style: BubbleKind; text: string; u: number; as?: { kind: string; text?: string }; color?: string; /** 字号；不给就按画面缩放定。 */ size?: number }

/** 断行单位：中文一个字一个单位，其余按词；单位前面的空白跟着这个单位。 */
export function wrapUnits(text: string): string[] {
  return text.match(/\s*(?:[㐀-鿿豈-﫿]|[^\s㐀-鿿豈-﫿]+)|\s+$/g) ?? [text];
}
/** 行首不放的标点：跟着上一行走。 */
const TRAIL = /^[，。！？、；：,.!?;:）)」』”’…]/;
export function wrapText(text: string, max: number, font: string): string[] {
  const lines: string[] = [];
  let cur = "";
  for (const para of text.split("\n")) {
    for (const unit of wrapUnits(para)) {
      if (cur && measure(cur + unit, font) > max && !TRAIL.test(unit)) {
        lines.push(cur.trimEnd());
        cur = unit.trimStart();
      } else cur += unit;
    }
    if (cur.trim()) lines.push(cur.trimEnd());
    cur = "";
  }
  return lines;
}

/** 冒气泡：挂在头顶上，摆不下就往里挪；`taken` 是别的气泡和人占的地方。 */
export function drawBubbleOn(ctx: Ctx, b: BubbleSpec, who: Body, view: Rect, clock: number, taken: Rect[], zoom: number, still = false): void {
  const size = b.size ?? clamp(17 / zoom, 34, 72);
  const font = `${size}px ${HAND_FONT}`;
  const pic = b.as && isProp(b.as.kind) ? propSize(b.as.kind) : null;
  const pk = pic ? Math.min((size * 4.2) / pic.h, (size * 5.5) / pic.w) : 0;
  const lines = b.text ? wrapText(b.text, Math.min(size * 13, view.width * 0.42), font) : [];
  const tw = Math.max(0, ...lines.map((l) => measure(l, font)));
  const lh = size * 1.32;
  const w = Math.max(tw, pic ? pic.w * pk : 0, size * 1.6) + size * 1.5;
  const h = lines.length * lh + (pic ? pic.h * pk + (lines.length ? size * 0.4 : 0) : 0) + size * 1.1;
  const m = size * 0.5;
  const side = who.head.x < view.x + view.width / 2 ? 1 : -1;
  // 头顶上，往两边挪一挪、再抬高一点；实在不行放到脸旁边。前面的更好。
  const over = (dx: number, up: number): Point => ({ x: who.top.x - w / 2 + side * w * dx, y: who.top.y - h - size * up });
  const spots: Point[] = [
    ...[0.18, 0.4, -0.05, -0.3].map((dx) => over(dx, 1.2)),
    ...[0.18, 0.4, -0.3].map((dx) => over(dx, 3.2)),
    { x: who.head.x + side * (who.headR + size) + (side > 0 ? 0 : -w), y: who.head.y - h - size * 0.2 },
    { x: who.head.x - side * (who.headR + size) - (side > 0 ? w : 0), y: who.head.y - h - size * 0.2 },
    { x: who.head.x + side * (who.headR + size * 1.6) + (side > 0 ? 0 : -w), y: who.head.y - h * 0.4 },
  ].map((p) => ({ x: clamp(p.x, view.x + m, Math.max(view.x + m, view.x + view.width - w - m)), y: clamp(p.y, view.y + m, Math.max(view.y + m, view.y + view.height - h - m)) }));
  const area = (a: Rect, c: Rect) => Math.max(0, Math.min(a.x + a.width, c.x + c.width) - Math.max(a.x, c.x)) * Math.max(0, Math.min(a.y + a.height, c.y + c.height) - Math.max(a.y, c.y));
  const face: Rect = { x: who.head.x - who.headR, y: who.head.y - who.headR * 1.2, width: who.headR * 2, height: who.headR * 2.3 };
  const cost = (p: Point) => area({ x: p.x, y: p.y, width: w, height: h }, face) * 4 + taken.reduce((n, r) => n + area({ x: p.x, y: p.y, width: w, height: h }, r), 0);
  // 好出一截才换地方：东西在动的时候气泡不来回跳。
  const at = spots.reduce((best, p) => (cost(p) + w * h * 0.06 < cost(best) ? p : best), spots[0]);
  taken.push({ x: at.x, y: at.y, width: w, height: h });
  const inside = who.mouth.x > at.x && who.mouth.x < at.x + w && who.mouth.y > at.y && who.mouth.y < at.y + h;
  const c: Point = { x: at.x + w / 2, y: at.y + h / 2 };
  const target: Point = b.style === "thought" ? { x: mix(who.top.x, c.x, 0.12), y: who.top.y + who.headR * 0.2 } : who.mouth;
  // 尾巴停在嘴边，不戳到脸上。
  const d = Math.hypot(c.x - target.x, c.y - target.y) || 1;
  const gap = b.style === "thought" ? size * 0.3 : who.headR * 0.95;
  const to: Point = inside ? c : { x: target.x + ((c.x - target.x) / d) * gap, y: target.y + ((c.y - target.y) / d) * gap };
  const k = still ? 1 : Math.max(0.01, spring(Math.min(1, b.u * 2.2), 0.45));
  ctx.save();
  ctx.translate(to.x, to.y);
  ctx.scale(k, k);
  ctx.translate(-to.x, -to.y);
  const p = new Pen(5 + boil(clock, still) * 7, 3 * clamp(size / 28, 0.7, 2), 0.7);
  drawBubble(p, b.style, { x: at.x, y: at.y, w, h }, [to.x, to.y], still ? 0 : clock, b.color ?? "#ffffff");
  paint(ctx as never, p.marks);
  let y = at.y + size * 0.55;
  if (pic) {
    const q = new Pen(9 + boil(clock, still) * 7, 3, 0.85);
    q.at(c.x, y + pic.h * pk, () => drawProp(q, { kind: b.as!.kind as never, t: clock, ...propState(b.as!.kind as never, undefined, undefined), text: b.as!.text, still }), { sx: pk });
    paint(ctx as never, q.marks);
    y += pic.h * pk + size * 0.4;
  }
  ctx.font = font;
  ctx.fillStyle = "#1e1e1e";
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  // 字跟着说话写出来。
  let left = b.u >= 1 || still ? Infinity : Math.ceil(b.u * 1.25 * [...lines.join("")].length);
  for (const line of lines) {
    if (left <= 0) break;
    const chars = [...line];
    ctx.fillText(chars.slice(0, left).join(""), c.x - measure(line, font) / 2, y + lh / 2);
    left -= chars.length;
    y += lh;
  }
  ctx.restore();
}

const bubbleFor = (text: string, mood?: string, pose?: string): BubbleKind => (pose === "whisper" ? "whisper" : pose === "think" ? "thought" : mood === "furious" || mood === "angry" || mood === "shocked" || /[！!]{2,}$/.test(text) ? "shout" : "speech");

// ---- 导演提示 ----

function drawCue(ctx: Ctx, a: ActiveCue, i: StageInput, all: ReadonlyMap<string, El>): void {
  const seed = 2 + boil(i.clock, i.still) * 5;
  if (a.cue.kind === "fx" && a.cue.fx && isFx(a.cue.fx)) {
    const e = a.cue.id ? all.get(a.cue.id) : undefined;
    const c = a.target ?? center(viewRect(i));
    const r = a.cue.r ?? (e ? clamp(Math.max(e.width, e.height) * 0.62, 60, 420) : 180);
    const p = new Pen(seed, 3 * clamp(r / 140, 0.8, 2.2), 0.9);
    if (a.cue.fx === "fire" && e && !a.cue.r) {
      // 着火的是谁：火从脚下烧起来，烧到半人高，脸和表情还看得见。
      const h = clamp(e.height * 0.36, 40, 170);
      const n = Math.max(1, Math.round(e.width / (h * 1.5)));
      for (let q = 0; q < n; q++) p.at(c.x + (q - (n - 1) / 2) * h * 1.35, c.y + e.height / 2 - h * 0.66, () => drawFx(p, "fire", a.p, a.t + q * 1.7, h));
    } else p.at(c.x, c.y, () => drawFx(p, a.cue.fx as never, a.p, a.t, r));
    paint(ctx as never, p.marks);
    return;
  }
  if (a.cue.kind === "point" && a.target) {
    // 圈一下：手画的圈描两圈，然后淡掉。
    const p = new Pen(seed, 4.4 / Math.sqrt(i.cam.zoom), 1.2);
    const e = a.cue.id ? all.get(a.cue.id) : undefined;
    const r = e ? Math.max(e.width, e.height) * 0.5 + 22 : 40 / i.cam.zoom;
    const ry = e ? Math.max(26, Math.min(e.height * 0.5 + 22, r)) : r;
    const pts: Pt[] = [];
    const n = 46;
    const go = Math.min(1, a.p * 2.6);
    for (let k = 0; k <= n * go; k++) {
      const q = -2 + (k / n) * Math.PI * 2.35;
      const w = 1 + 0.05 * Math.sin(k * 0.33);
      pts.push([a.target.x + Math.cos(q) * Math.max(r, 30) * w, a.target.y + Math.sin(q) * ry * w]);
    }
    if (pts.length > 1) p.curve(pts, { ink: "#e03131", alpha: a.p > 0.72 ? (1 - a.p) / 0.28 : 1, taper: 0.2 });
    paint(ctx as never, p.marks);
    return;
  }
  if (a.cue.kind === "send" && a.paths) {
    const color = a.cue.color || "#f08c00";
    const e = minJerk(a.p);
    for (const path of a.paths) {
      const len = path.reduce((n, q, k) => (k ? n + Math.hypot(q.x - path[k - 1].x, q.y - path[k - 1].y) : 0), 0);
      const arc = (a.cue.arc ?? 0) * len;
      const at = (u: number): Point => {
        const q = pointAt(path, u);
        return { x: q.x, y: q.y - Math.sin(clamp(u) * Math.PI) * arc };
      };
      const head = at(e);
      const z = 1 / Math.sqrt(i.cam.zoom);
      const p = new Pen(seed, 3, 0.9);
      const show = Math.min(1, a.p * 8, (1 - a.p) * 8);
      if (a.cue.as && isProp(a.cue.as.kind)) {
        const size = propSize(a.cue.as.kind);
        const k = clamp(96 / Math.max(size.w, size.h), 0.35, 1.2) * Math.max(0.01, show) * Math.max(1, z * 0.8);
        const back = at(Math.max(0, e - 0.03));
        const lean = arc ? (i.still ? 0 : e * 360 * Math.sign(path[path.length - 1].x - path[0].x || 1)) : clamp((head.x - back.x) * 0.5, -14, 14);
        // 后面拖几道风。
        for (const o of [-14, 0, 14]) {
          const [t0, t1] = [at(Math.max(0, e - 0.13)), at(Math.max(0, e - 0.05))];
          if (a.p > 0.12 && a.p < 0.9) p.line([[t0.x, t0.y + o * k * 1.6], [t1.x, t1.y + o * k * 1.6]], { ink: "#adb5bd", w: 2.6, alpha: 0.8 });
        }
        p.at(head.x, head.y + (size.h * k) / 2, () => p.at(0, -size.h / 2, () => p.at(0, size.h / 2, () => drawProp(p, { kind: a.cue.as!.kind as never, t: i.clock, ...propState(a.cue.as!.kind as never, undefined, undefined), text: a.cue.as!.text, color: a.cue.as!.color, ...(a.cue.as!.mood && isMood(a.cue.as!.mood) ? { mood: a.cue.as!.mood } : {}) })), { rot: lean }), { sx: k });
      } else {
        // 一颗墨点拖着尾巴跑。
        const n = 9;
        for (let k = n; k > 0; k--) {
          const q = at(Math.max(0, e - k * 0.018));
          p.ellipse(q.x, q.y, (9 - k * 0.75) * z, (9 - k * 0.75) * z, { fill: color, ink: false, alpha: (1 - k / (n + 1)) * 0.5 * show });
        }
        p.ellipse(head.x, head.y, 10 * z * show, 10 * z * show, { fill: color, w: 2.6 });
      }
      paint(ctx as never, p.marks);
    }
  }
}

// ---- 整个画面 ----

/** 两个人站近了，脚下的名字会叠在一起：右边那个的名字往下让一行（离得越近让得越多，走动时是滑下去的）。 */
export function nameShifts(elements: readonly El[]): Map<string, number> {
  const names = elements.filter((e) => e.type === "text" && !e.isDeleted && e.id.endsWith("__name")).sort((a, b) => a.x + a.width / 2 - b.x - b.width / 2);
  const out = new Map<string, number>();
  for (let k = 1; k < names.length; k++) {
    const e = names[k];
    let shift = 0;
    for (const o of names.slice(0, k)) {
      const y = o.y + (out.get(o.id) ?? 0);
      if (Math.abs(y - e.y) > o.height * 0.7) continue;
      const over = Math.min(o.x + o.width, e.x + e.width) - Math.max(o.x, e.x) + e.height * 0.35;
      shift = Math.max(shift, clamp(over / (e.height * 0.7)) * e.height);
    }
    if (shift > 0.5) out.set(e.id, shift);
  }
  return out;
}

/** 画板上的一切（不含底色、主持、字幕）。返回每个人身上的点。 */
export function drawStage(ctx: Ctx, i: StageInput): Map<string, Body> {
  const bodies = new Map<string, Body>();
  const view = viewRect(i);
  const all = new Map(i.elements.map((e) => [e.id, e]));
  ctx.save();
  ctx.translate(i.width / 2, i.height / 2);
  ctx.scale(i.cam.zoom, i.cam.zoom);
  ctx.translate(-i.cam.cx, -i.cam.cy);
  const lower = nameShifts(i.elements);
  let tucked = i.behind;
  const pass = () => {
    ctx.save();
    ctx.translate(i.cam.cx, i.cam.cy);
    ctx.scale(1 / i.cam.zoom, 1 / i.cam.zoom);
    ctx.translate(-i.width / 2, -i.height / 2);
    tucked?.();
    ctx.restore();
    tucked = undefined;
  };
  for (let e of i.elements) {
    if (tucked && !e.isDeleted && (actorOf(e) || propOf(e))) pass();
    if (e.isDeleted || i.skip?.has(e.id)) continue;
    const l = i.live?.get(e.id);
    if (lower.has(e.id)) e = { ...e, y: e.y + lower.get(e.id)! } as El;
    if (!meets(boxOf(e), view, backdropOf(e) ? (i.bleed ? 400 : 0) : l ? 700 : 60)) continue;
    drawElement(ctx, e, l, i, bodies, all);
  }
  if (tucked) pass();
  for (const a of i.cues ?? []) if (a.cue.kind !== "bubble") drawCue(ctx, a, i, all);
  const taken: Rect[] = i.elements.filter((e) => actorOf(e) && meets(boxOf(e), view, 0)).map((e) => {
    const b = boxOf(e);
    return { x: b.x + b.width * 0.22, y: b.y + b.height * 0.1, width: b.width * 0.56, height: b.height * 0.5 };
  });
  // 摆着的东西、写着的字也别挡。
  taken.push(...i.elements.filter((e) => (e.type === "text" || propOf(e)) && meets(boxOf(e), view, 0)).map(boxOf));
  for (const a of i.cues ?? []) {
    if (a.cue.kind !== "bubble") continue;
    const who = a.cue.id ? bodies.get(a.cue.id) : undefined;
    const spot = a.target ?? center(view);
    drawBubbleOn(ctx, { style: a.cue.style ?? "speech", text: a.cue.text ?? "", u: Math.min(1, a.t / 0.9), as: a.cue.as, color: a.cue.color }, who ?? { head: spot, top: spot, mouth: spot, hand: spot, headR: 4 }, view, i.clock, taken, i.cam.zoom, i.still);
  }
  const s = i.speaking;
  const who = s?.who ? bodies.get(s.who) : undefined;
  if (s && who) {
    const spec = actorOf(all.get(s.who!)) ?? propOf(all.get(s.who!));
    drawBubbleOn(ctx, { style: bubbleFor(s.text, spec?.mood, (spec as { pose?: string } | null)?.pose), text: s.text, u: clamp(((i.now ?? i.clock) - s.t0) / Math.max(0.5, s.t1 - s.t0)) }, who, view, i.clock, taken, i.cam.zoom, i.still);
  }
  ctx.restore();
  return bodies;
}

export type { Mark };
