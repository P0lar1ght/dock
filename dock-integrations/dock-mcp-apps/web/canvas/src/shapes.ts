// 画板元素 → 笔画：外轮廓、填色、文字、手画线，都能「画到一半」，并给出笔尖此刻在哪。
//
// 参数照抄 Excalidraw 0.18 的 scene/Shape.ts（同一个 roughjs、同一个 seed），所以画完的样子和编辑器里那份一致；
// 多出来的是进度：轮廓一笔笔描、排线一根根涂、字一个个写。

import { getStroke } from "perfect-freehand";
import rough from "roughjs/bundled/rough.esm.js";
import { clamp } from "./motion.ts";
import type { El } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
export type P = readonly [number, number];

/** 一笔：折线（一组同时画的几遍算一笔，手绘线条会描两遍）。 */
interface Stroke {
  passes: P[][];
  len: number;
}
export interface Ink {
  strokes: Stroke[];
  len: number;
  stroke: string;
  width: number;
  dash: number[] | null;
  /** 实心填：填的区域（奇偶）；排线：一根根线。 */
  fill: { color: string; area?: P[][]; lines?: P[][]; weight: number; len: number } | null;
  /** 手画线：一整块轮廓，按长度比例取前面那段的点重算。 */
  free?: (u: number) => P[];
  /** 箭头两端的头：线画到头才画。 */
  heads: { strokes: Stroke[]; fill: string | null; area: P[][]; width: number; dash: number[] | null }[];
}

const generator = rough.generator();

const clear = (c: unknown) => !c || c === "transparent" || (typeof c === "string" && /^#[0-9a-f]{6}00$/i.test(c));
const dist = (a: P, b: P) => Math.hypot(a[0] - b[0], a[1] - b[1]);
export const lengthOf = (p: readonly P[]) => {
  let n = 0;
  for (let i = 1; i < p.length; i++) n += dist(p[i - 1], p[i]);
  return n;
};

// ---- roughjs 的 op → 折线 ----

function flatten(ops: { op: string; data: number[] }[]): P[][] {
  const out: P[][] = [];
  let cur: P[] = [];
  let at: P = [0, 0];
  for (const { op, data } of ops) {
    if (op === "move") {
      if (cur.length > 1) out.push(cur);
      at = [data[0], data[1]];
      cur = [at];
    } else if (op === "lineTo") {
      at = [data[0], data[1]];
      cur.push(at);
    } else if (op === "bcurveTo") {
      const [x1, y1, x2, y2, x3, y3] = data;
      const n = clamp(Math.ceil((dist(at, [x1, y1]) + dist([x1, y1], [x2, y2]) + dist([x2, y2], [x3, y3])) / 14), 4, 24);
      for (let i = 1; i <= n; i++) {
        const t = i / n;
        const m = 1 - t;
        cur.push([m * m * m * at[0] + 3 * m * m * t * x1 + 3 * m * t * t * x2 + t * t * t * x3, m * m * m * at[1] + 3 * m * m * t * y1 + 3 * m * t * t * y2 + t * t * t * y3]);
      }
      at = [x3, y3];
    }
  }
  if (cur.length > 1) out.push(cur);
  return out;
}

/** 几条路径 → 几笔：起点终点都挨着上一条的，是同一笔描的第二遍。 */
function strokesOf(paths: P[][]): Stroke[] {
  const out: Stroke[] = [];
  for (const p of paths) {
    const len = lengthOf(p);
    const last = out[out.length - 1];
    const near = Math.max(9, len * 0.06);
    if (last && last.passes.length === 1 && dist(last.passes[0][0], p[0]) < near && dist(last.passes[0][last.passes[0].length - 1], p[p.length - 1]) < near) {
      last.passes.push(p);
      last.len = Math.max(last.len, len);
    } else out.push({ passes: [p], len });
  }
  return out;
}

// ---- 选项（同 Excalidraw）----

function roughness(e: El): number {
  const r = typeof e.roughness === "number" ? e.roughness : 1;
  const [max, min] = [Math.max(e.width, e.height), Math.min(e.width, e.height)];
  const linear = e.type === "line" || e.type === "arrow";
  if ((min >= 20 && max >= 50) || (min >= 15 && !!e.roundness && !linear && e.type !== "ellipse") || (linear && max >= 50)) return r;
  return Math.min(r / (max < 10 ? 3 : 2), 2.5);
}
const dashOf = (e: El, w = e.strokeWidth): number[] | null => (e.strokeStyle === "dashed" ? [8, 8 + w] : e.strokeStyle === "dotted" ? [1.5, 6 + w] : null);
const loops = (pts: readonly P[]) => pts.length >= 3 && dist(pts[0], pts[pts.length - 1]) <= 8;

function options(e: El, continuous = false): Record<string, any> {
  const w = typeof e.strokeWidth === "number" ? e.strokeWidth : 2;
  const o: Record<string, any> = {
    seed: e.seed || 1, disableMultiStroke: !!dashOf(e), strokeWidth: dashOf(e) ? w + 0.5 : w, fillWeight: w / 2, hachureGap: w * 4,
    roughness: roughness(e), stroke: e.strokeColor, preserveVertices: continuous || (e.roughness ?? 1) < 2,
  };
  const area = e.type === "rectangle" || e.type === "diamond" || e.type === "ellipse" || ((e.type === "line" || e.type === "freedraw") && loops(e.points ?? []));
  if (area && !clear(e.backgroundColor)) {
    o.fill = e.backgroundColor;
    o.fillStyle = e.fillStyle ?? "solid";
  }
  if (e.type === "ellipse") o.curveFitting = 1;
  return o;
}

function radius(x: number, e: El): number {
  if (!e.roundness) return 0;
  if (e.roundness.type === 3) {
    const fixed = e.roundness.value ?? 32;
    return x <= fixed / 0.25 ? x * 0.25 : fixed;
  }
  return x * 0.25;
}

function elbow(points: readonly P[]): string {
  const d = [`M ${points[0][0]} ${points[0][1]}`];
  for (let i = 1; i < points.length - 1; i++) {
    const [a, b, c] = [points[i - 1], points[i], points[i + 1]];
    const r = Math.min(16, dist(b, c) / 2, dist(b, a) / 2);
    const toward = (q: P): P => {
      const l = dist(b, q) || 1;
      return [b[0] + ((q[0] - b[0]) / l) * r, b[1] + ((q[1] - b[1]) / l) * r];
    };
    const [p, q] = [toward(a), toward(c)];
    d.push(`L ${p[0]} ${p[1]} Q ${b[0]} ${b[1]}, ${q[0]} ${q[1]}`);
  }
  const z = points[points.length - 1];
  d.push(`L ${z[0]} ${z[1]}`);
  return d.join(" ");
}

type Drawable = { sets: { type: string; ops: { op: string; data: number[] }[] }[] };

function drawable(e: El): Drawable | null {
  const [w, h] = [e.width, e.height];
  switch (e.type) {
    case "rectangle": {
      if (!e.roundness) return generator.rectangle(0, 0, w, h, options(e)) as Drawable;
      const r = radius(Math.min(w, h), e);
      return generator.path(`M ${r} 0 L ${w - r} 0 Q ${w} 0, ${w} ${r} L ${w} ${h - r} Q ${w} ${h}, ${w - r} ${h} L ${r} ${h} Q 0 ${h}, 0 ${h - r} L 0 ${r} Q 0 0, ${r} 0`, options(e, true)) as Drawable;
    }
    case "diamond": {
      const [tx, ty, rx, ry, bx, by, lx, ly] = [Math.floor(w / 2) + 1, 0, w, Math.floor(h / 2) + 1, Math.floor(w / 2) + 1, h, 0, Math.floor(h / 2) + 1];
      if (!e.roundness) return generator.polygon([[tx, ty], [rx, ry], [bx, by], [lx, ly]], options(e)) as Drawable;
      const [v, z] = [radius(Math.abs(tx - lx), e), radius(Math.abs(ry - ty), e)];
      return generator.path(
        `M ${tx + v} ${ty + z} L ${rx - v} ${ry - z} C ${rx} ${ry}, ${rx} ${ry}, ${rx - v} ${ry + z} L ${bx + v} ${by - z} C ${bx} ${by}, ${bx} ${by}, ${bx - v} ${by - z} L ${lx + v} ${ly + z} C ${lx} ${ly}, ${lx} ${ly}, ${lx + v} ${ly - z} L ${tx - v} ${ty + z} C ${tx} ${ty}, ${tx} ${ty}, ${tx + v} ${ty + z}`,
        options(e, true),
      ) as Drawable;
    }
    case "ellipse":
      return generator.ellipse(w / 2, h / 2, w, h, options(e)) as Drawable;
    case "line":
    case "arrow": {
      const pts = (e.points?.length ? e.points : [[0, 0]]) as [number, number][];
      const o = options(e);
      if (e.elbowed) return generator.path(elbow(pts), options(e, true)) as Drawable;
      if (e.roundness) return generator.curve(pts, o) as Drawable;
      return (o.fill ? generator.polygon(pts, o) : generator.linearPath(pts, o)) as Drawable;
    }
    default:
      return null;
  }
}

// ---- 箭头的头 ----

const HEAD_SIZE: Record<string, number> = { arrow: 25, diamond: 12, diamond_outline: 12, crowfoot_many: 20, crowfoot_one: 20, crowfoot_one_or_many: 20 };
const turn = ([x, y]: P, [cx, cy]: P, deg: number): P => {
  const a = (deg * Math.PI) / 180;
  const [c, s] = [Math.cos(a), Math.sin(a)];
  return [cx + (x - cx) * c - (y - cy) * s, cy + (x - cx) * s + (y - cy) * c];
};

function headOf(e: El, line: P[], end: boolean, kind: string): Ink["heads"][number] | null {
  const pts = end ? line : [...line].reverse();
  const tip = pts[pts.length - 1];
  // 朝向：从尖端往回走一小段看过去（和 Excalidraw 取曲线上 0.3 处一样，避开抖动）。
  const total = lengthOf(pts);
  let back = Math.min(total * 0.3, 30);
  let from: P = pts[0];
  for (let i = pts.length - 1; i > 0; i--) {
    const d = dist(pts[i], pts[i - 1]);
    if (d >= back) {
      from = [pts[i][0] + ((pts[i - 1][0] - pts[i][0]) * back) / (d || 1), pts[i][1] + ((pts[i - 1][1] - pts[i][1]) * back) / (d || 1)];
      break;
    }
    back -= d;
  }
  const l = dist(tip, from) || 1;
  const [nx, ny] = [(tip[0] - from[0]) / l, (tip[1] - from[1]) / l];
  const p = e.points as P[];
  const seg = p.length > 1 ? (end ? dist(p[p.length - 1], p[p.length - 2]) : dist(p[0], p[1])) : total;
  const size = Math.min(HEAD_SIZE[kind] ?? 15, seg * (kind.startsWith("diamond") ? 0.25 : 0.5));
  const base: P = [tip[0] - nx * size, tip[1] - ny * size];
  const w = e.strokeWidth;
  const o = { ...options(e), roughness: Math.min(1, roughness(e)), disableMultiStroke: false } as Record<string, any>;
  const lines = (list: [P, P][]) => list.flatMap(([a, b]) => flatten((generator.line(a[0], a[1], b[0], b[1], o) as Drawable).sets[0].ops));
  const make = (paths: P[][], area: P[][], fill: string | null) => ({ strokes: strokesOf(paths), fill, area, width: w, dash: null });
  if (kind === "dot" || kind === "circle" || kind === "circle_outline") {
    const d = size + w - 2;
    const c = generator.circle(tip[0], tip[1], d, { ...o, roughness: Math.min(0.5, roughness(e)), fill: "x", fillStyle: "solid" }) as Drawable;
    return make(flatten(c.sets.find((s) => s.type === "path")!.ops), flatten(c.sets.find((s) => s.type === "fillPath")!.ops), kind === "circle_outline" ? "#ffffff" : e.strokeColor);
  }
  const angle = kind === "bar" ? 90 : kind === "arrow" ? 20 : 25;
  if (kind.startsWith("crowfoot")) {
    const [a, b] = [turn(tip, base, -angle), turn(tip, base, angle)];
    const ls: [P, P][] = kind === "crowfoot_one" ? [[a, b]] : [[base, a], [base, b], ...(kind === "crowfoot_one_or_many" ? ([[a, b]] as [P, P][]) : [])];
    return make(lines(ls), [], null);
  }
  const [a, b] = [turn(base, tip, -angle), turn(base, tip, angle)];
  if (kind.startsWith("triangle") || kind.startsWith("diamond")) {
    const poly = kind.startsWith("triangle") ? [tip, a, b] : [tip, a, [tip[0] - nx * size * 2, tip[1] - ny * size * 2] as P, b];
    const g = generator.polygon(poly as [number, number][], o) as Drawable;
    return make(flatten(g.sets.find((s) => s.type === "path")!.ops), [[...poly, tip]], kind.endsWith("outline") ? "#ffffff" : e.strokeColor);
  }
  return make(lines([[a, tip], [b, tip]]), [], null);
}

// ---- 元素 → 笔画（按对象缓存：时间轴里画完的元素一直是同一个对象）----

const cache = new WeakMap<El, Ink | null>();

export function inkOf(e: El): Ink | null {
  const hit = cache.get(e);
  if (hit !== undefined) return hit;
  const made = build(e);
  cache.set(e, made);
  return made;
}

function build(e: El): Ink | null {
  if (e.type === "freedraw") {
    const pts = ((e.points ?? []) as P[]).map((p, i) => (e.simulatePressure === false && e.pressures?.[i] !== undefined ? [p[0], p[1], e.pressures[i]] : [p[0], p[1]]) as unknown as P);
    if (!pts.length) return null;
    const total = lengthOf(pts);
    const size = (e.strokeWidth ?? 2) * 4.25;
    const free = (u: number): P[] => {
      let left = clamp(u, 0, 1) * total;
      const part: P[] = [pts[0]];
      for (let i = 1; i < pts.length && left > 0; i++) {
        const d = dist(pts[i - 1], pts[i]);
        part.push(pts[i]);
        left -= d;
      }
      return getStroke((u >= 1 ? pts : part) as unknown as number[][], {
        simulatePressure: e.simulatePressure !== false, size, thinning: 0.6, smoothing: 0.5, streamline: 0.5, easing: (t) => Math.sin((t * Math.PI) / 2), last: u < 1 || !!e.lastCommittedPoint,
      }) as unknown as P[];
    };
    const fill = loops(pts) && !clear(e.backgroundColor) ? { color: e.backgroundColor as string, area: [[...pts]], weight: 1, len: total * 0.3 } : null;
    return { strokes: [{ passes: [pts], len: total }], len: total, stroke: e.strokeColor, width: 0, dash: null, fill, free, heads: [] };
  }
  const d = drawable(e);
  if (!d) return null;
  const paths: P[][] = [];
  let fill: Ink["fill"] = null;
  for (const set of d.sets) {
    const flat = flatten(set.ops);
    if (set.type === "path") paths.push(...flat);
    else if (set.type === "fillPath") fill = { color: e.backgroundColor, area: flat, weight: 1, len: 0 };
    else if (set.type === "fillSketch") fill = { color: e.backgroundColor, lines: flat, weight: (e.strokeWidth ?? 2) / 2, len: flat.reduce((n, p) => n + lengthOf(p), 0) };
  }
  const strokes = strokesOf(paths);
  const len = strokes.reduce((n, s) => n + s.len, 0);
  if (fill && !fill.len) fill.len = len * 0.45;
  const heads: Ink["heads"] = [];
  if (e.type === "arrow" && paths.length) {
    const whole = strokes.length === 1 ? strokes[0].passes[0] : strokes.flatMap((s) => s.passes[0]);
    if (e.startArrowhead) { const h = headOf(e, whole, false, e.startArrowhead); if (h) heads.push(h); }
    if (e.endArrowhead !== null) { const h = headOf(e, whole, true, e.endArrowhead ?? "arrow"); if (h) heads.push(h); }
  }
  return { strokes, len, stroke: e.strokeColor, width: dashOf(e) ? (e.strokeWidth ?? 2) + 0.5 : (e.strokeWidth ?? 2), dash: dashOf(e), fill, heads };
}

/** 画轮廓占整个过程多大一段（剩下的是填色、箭头头）。 */
const outlineShare = (ink: Ink) => {
  const extra = (ink.fill ? Math.min(ink.fill.len, ink.len * 0.9) : 0) + ink.heads.length * 26;
  return ink.len / (ink.len + extra || 1);
};

function trace(ctx: CanvasRenderingContext2D, p: readonly P[]): void {
  ctx.moveTo(p[0][0], p[0][1]);
  for (let i = 1; i < p.length; i++) ctx.lineTo(p[i][0], p[i][1]);
}

/** 折线的前一截（按这条自己的长度比例）。 */
function part(p: P[], u: number): P[] {
  if (u >= 1) return p;
  let left = clamp(u, 0, 1) * lengthOf(p);
  const out: P[] = [p[0]];
  for (let i = 1; i < p.length; i++) {
    const d = dist(p[i - 1], p[i]);
    if (left >= d) {
      out.push(p[i]);
      left -= d;
      continue;
    }
    if (d > 0) out.push([p[i - 1][0] + ((p[i][0] - p[i - 1][0]) * left) / d, p[i - 1][1] + ((p[i][1] - p[i - 1][1]) * left) / d]);
    break;
  }
  return out;
}

const pathCache = new WeakMap<Ink, { outline: Path2D; area: Path2D | null; lines: Path2D | null }>();
function whole(ink: Ink) {
  let c = pathCache.get(ink);
  if (c) return c;
  const line = (list: P[][], close = false) => {
    const p = new Path2D();
    for (const q of list) {
      p.moveTo(q[0][0], q[0][1]);
      for (let i = 1; i < q.length; i++) p.lineTo(q[i][0], q[i][1]);
      if (close) p.closePath();
    }
    return p;
  };
  c = {
    outline: ink.free ? line([ink.free(1)], true) : line(ink.strokes.flatMap((s) => s.passes)),
    area: ink.fill?.area ? line(ink.fill.area, true) : null,
    lines: ink.fill?.lines ? line(ink.fill.lines) : null,
  };
  pathCache.set(ink, c);
  return c;
}

/** 画一个图形（ctx 已经在元素自己的坐标里）。`u` = 画到几成。 */
type Tint = (color: string) => string;
const same: Tint = (c) => c;
const nights = new Map<string, string>();
let swatch: CanvasRenderingContext2D | null = null;
/** 深色主题里这个颜色该是什么：和 Excalidraw 一样（反相 93% + 色相转 180°），直接换颜色，不套滤镜。 */
export const night: Tint = (c) => {
  const known = nights.get(c);
  if (known) return known;
  swatch ??= document.createElement("canvas").getContext("2d", { willReadFrequently: true })!;
  swatch.clearRect(0, 0, 1, 1);
  swatch.fillStyle = "#000";
  swatch.fillStyle = c;
  swatch.fillRect(0, 0, 1, 1);
  const [r, g, b, a] = swatch.getImageData(0, 0, 1, 1).data;
  const v = [r, g, b].map((x) => 255 * 0.93 - x * 0.86);
  const mix = (m: readonly number[]) => Math.round(Math.max(0, Math.min(255, m[0] * v[0] + m[1] * v[1] + m[2] * v[2])));
  const out = a === 0 ? c : `rgba(${mix([-0.574, 1.43, 0.144])}, ${mix([0.426, 0.43, 0.144])}, ${mix([0.426, 1.43, -0.856])}, ${(a / 255).toFixed(3)})`;
  nights.set(c, out);
  return out;
};

export function drawInk(ctx: CanvasRenderingContext2D, ink: Ink, u = 1, tint: Tint = same): void {
  ctx.lineJoin = "round";
  ctx.lineCap = "round";
  const share = outlineShare(ink);
  const k = u >= 1 ? 1 : clamp(u / share, 0, 1);
  const rest = u >= 1 ? 1 : clamp((u - share * 0.82) / (1 - share * 0.82), 0, 1);
  const paths = whole(ink);
  const base = ctx.globalAlpha;
  if (ink.fill && rest > 0) {
    ctx.save();
    if (paths.area) {
      ctx.fillStyle = tint(ink.fill.color);
      if (rest < 1) {
        // 颜色从左上往右下漫开。
        const b = bounds(ink.fill.area!);
        const reach = (b.w + b.h) * rest * 1.15;
        ctx.beginPath();
        ctx.moveTo(b.x - 4, b.y - 4);
        const n = 10;
        for (let i = 0; i <= n; i++) {
          const a = (i / n) * (Math.PI / 2);
          const r = reach * (1 + 0.07 * Math.sin(i * 2.4 + reach * 0.03));
          ctx.lineTo(b.x - 4 + Math.cos(a) * r * 1.1, b.y - 4 + Math.sin(a) * r * 1.1);
        }
        ctx.closePath();
        ctx.clip();
      }
      ctx.fill(paths.area, "evenodd");
    } else if (paths.lines) {
      ctx.strokeStyle = tint(ink.fill.color);
      ctx.lineWidth = ink.fill.weight;
      if (rest >= 1) ctx.stroke(paths.lines);
      else {
        const n = rest * ink.fill.lines!.length;
        ctx.beginPath();
        for (let i = 0; i < n; i++) trace(ctx, i + 1 > n ? part(ink.fill.lines![i], n - i) : ink.fill.lines![i]);
        ctx.stroke();
      }
    }
    ctx.restore();
  }
  if (!clear(ink.stroke)) {
    if (ink.free) {
      ctx.fillStyle = tint(ink.stroke);
      if (k >= 1) ctx.fill(paths.outline);
      else {
        const poly = ink.free(k);
        if (poly.length > 2) {
          ctx.beginPath();
          trace(ctx, poly);
          ctx.closePath();
          ctx.fill();
        }
      }
    } else {
      ctx.strokeStyle = tint(ink.stroke);
      ctx.lineWidth = ink.width;
      ctx.setLineDash(ink.dash ?? []);
      if (k >= 1) ctx.stroke(paths.outline);
      else {
        let left = k * ink.len;
        ctx.beginPath();
        for (const s of ink.strokes) {
          if (left <= 0) break;
          for (const p of s.passes) trace(ctx, part(p, left / (s.len || 1)));
          left -= s.len;
        }
        ctx.stroke();
      }
      ctx.setLineDash([]);
    }
    const head = u >= 1 ? 1 : clamp((u - share) / (1 - share || 1), 0, 1);
    if (head > 0)
      for (const h of ink.heads) {
        if (h.fill && h.area.length) {
          ctx.globalAlpha = base * head;
          ctx.fillStyle = tint(h.fill);
          ctx.beginPath();
          for (const a of h.area) trace(ctx, a);
          ctx.fill();
          ctx.globalAlpha = base;
        }
        ctx.strokeStyle = tint(ink.stroke);
        ctx.lineWidth = h.width;
        ctx.beginPath();
        for (const s of h.strokes) for (const p of s.passes) trace(ctx, part(p, head));
        ctx.stroke();
      }
  }
  ctx.globalAlpha = base;
}

function bounds(list: readonly (readonly P[])[]): { x: number; y: number; w: number; h: number } {
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const l of list)
    for (const [x, y] of l) {
      x0 = Math.min(x0, x);
      y0 = Math.min(y0, y);
      x1 = Math.max(x1, x);
      y1 = Math.max(y1, y);
    }
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

/** 画到 `u` 时笔尖在哪（元素自己的坐标）。 */
export function tipOf(ink: Ink, u: number): P {
  const share = outlineShare(ink);
  const k = clamp(u / share, 0, 1);
  if (k < 1 || (!ink.fill && !ink.heads.length)) {
    let left = k * ink.len;
    for (const s of ink.strokes) {
      if (left <= s.len) {
        const p = part(s.passes[0], left / (s.len || 1));
        return p[p.length - 1];
      }
      left -= s.len;
    }
    const last = ink.strokes[ink.strokes.length - 1]?.passes[0];
    return last ? last[last.length - 1] : [0, 0];
  }
  const v = clamp((u - share) / (1 - share || 1), 0, 1);
  if (ink.fill) {
    // 来回涂。
    const b = bounds(ink.fill.area ?? ink.fill.lines ?? [[[0, 0]]]);
    const z = Math.abs(((v * 7) % 2) - 1);
    return [b.x + b.w * (0.12 + 0.76 * v) + (z - 0.5) * b.w * 0.1, b.y + b.h * (0.18 + 0.64 * z)];
  }
  const h = ink.heads[ink.heads.length - 1].strokes[0]?.passes[0];
  if (!h) return [0, 0];
  const p = part(h, v);
  return p[p.length - 1];
}

// ---- 文字 ----

/** 字体的上下沿（每 em）：Excalidraw 的 FONT_METADATA。 */
const METRICS: Record<number, [number, number]> = { 1: [886, -374], 5: [886, -374], 6: [1011, -353], 7: [923, -220], 8: [750, -250], 2: [905, -212], 3: [1000, -234] };
const FAMILY: Record<number, string> = { 1: "Virgil", 2: "Helvetica", 3: "Cascadia", 5: "Excalifont", 6: "Nunito", 7: "Lilita One", 8: "Comic Shanns", 9: "Liberation Sans" };
export const HAND_FONT = 'Excalifont, Xiaolai, "HanziPen SC", "Hannotate SC", "Kaiti SC", "Segoe UI Emoji", "Apple Color Emoji", cursive';
export const fontOf = (family: number, size: number) =>
  family === 5 || family === 1 || !FAMILY[family] ? `${size}px ${HAND_FONT}` : `${size}px ${JSON.stringify(FAMILY[family])}, Xiaolai, "PingFang SC", sans-serif, "Segoe UI Emoji"`;

export interface TextLine { chars: string[]; x: number[]; width: number; y: number }
export interface TextInk { lines: TextLine[]; count: number; font: string; color: string; size: number }
export type Measure = (text: string, font: string) => number;

let ruler: CanvasRenderingContext2D | null = null;
export const measure: Measure = (text, font) => {
  if (typeof document === "undefined") return [...text].reduce((n, c) => n + (c.charCodeAt(0) < 256 ? 0.55 : 1), 0) * (parseFloat(font) || 20);
  ruler ??= document.createElement("canvas").getContext("2d")!;
  ruler.font = font;
  return ruler.measureText(text).width;
};

const textCache = new WeakMap<El, { epoch: number; ink: TextInk }>();
let epoch = 0;
/** 字体刚加载好：量过的宽度全部作废。 */
export const fontsChanged = () => void epoch++;

export function textInk(e: El): TextInk {
  const hit = textCache.get(e);
  if (hit && hit.epoch === epoch) return hit.ink;
  const size = typeof e.fontSize === "number" ? e.fontSize : 20;
  const font = fontOf(e.fontFamily ?? 5, size);
  const [asc, desc] = METRICS[e.fontFamily ?? 5] ?? METRICS[5];
  const lh = size * (e.lineHeight ?? 1.25);
  const em = size / 1000;
  const off = em * asc + (lh - em * asc + em * desc) / 2;
  const lines = String(e.text ?? "").replace(/\r\n?/g, "\n").split("\n").map((line, i): TextLine => {
    const chars = [...line];
    const width = measure(line, font);
    const x0 = e.textAlign === "center" ? (e.width - width) / 2 : e.textAlign === "right" ? e.width - width : 0;
    const x: number[] = [x0];
    for (let k = 1; k <= chars.length; k++) x.push(k === chars.length ? x0 + width : x0 + measure(chars.slice(0, k).join(""), font));
    return { chars, x, width, y: i * lh + off };
  });
  const ink: TextInk = { lines, count: lines.reduce((n, l) => n + l.chars.length, 0), font, color: e.strokeColor, size };
  textCache.set(e, { epoch, ink });
  return ink;
}

/** 写字：前面的字写完了，正在写的那个从左往右露出来。 */
/** `rim`：字外面垫一圈底色，写在花哨的布景上也看得清。 */
export function drawText(ctx: CanvasRenderingContext2D, ink: TextInk, u = 1, tint: Tint = same, rim?: string): void {
  if (rim) {
    ctx.save();
    ctx.strokeStyle = rim;
    ctx.lineWidth = Math.max(4, ink.size * 0.2);
    ctx.lineJoin = "round";
    writeText(ctx, ink, u, (s, x, y) => ctx.strokeText(s, x, y));
    ctx.restore();
  }
  ctx.fillStyle = tint(ink.color);
  writeText(ctx, ink, u, (s, x, y) => ctx.fillText(s, x, y));
}

function writeText(ctx: CanvasRenderingContext2D, ink: TextInk, u: number, put: (s: string, x: number, y: number) => void): void {
  ctx.font = ink.font;
  ctx.textAlign = "left";
  ctx.textBaseline = "alphabetic";
  let left = u >= 1 ? Infinity : u * ink.count;
  for (const l of ink.lines) {
    if (left <= 0) return;
    if (left >= l.chars.length) {
      put(l.chars.join(""), l.x[0], l.y);
      left -= l.chars.length;
      continue;
    }
    const n = Math.floor(left);
    const f = left - n;
    if (n) put(l.chars.slice(0, n).join(""), l.x[0], l.y);
    if (f > 0) {
      ctx.save();
      ctx.beginPath();
      const w = l.x[n + 1] - l.x[n];
      ctx.rect(l.x[n] - 1, l.y - ink.size * 1.1, w * f + 1, ink.size * 1.6);
      ctx.clip();
      put(l.chars[n], l.x[n], l.y);
      ctx.restore();
    }
    return;
  }
}

export function textTip(ink: TextInk, u: number): P {
  let left = clamp(u, 0, 0.9999) * ink.count;
  for (const l of ink.lines) {
    if (left >= l.chars.length) {
      left -= l.chars.length;
      continue;
    }
    const n = Math.floor(left);
    const f = left - n;
    const w = l.x[n + 1] - l.x[n];
    // 写一个字：笔在字的高度里上下走两趟。
    return [l.x[n] + w * f, l.y - ink.size * (0.36 + 0.3 * Math.sin(f * Math.PI * 4 + n))];
  }
  const z = ink.lines[ink.lines.length - 1];
  return z ? [z.x[z.x.length - 1], z.y] : [0, 0];
}
