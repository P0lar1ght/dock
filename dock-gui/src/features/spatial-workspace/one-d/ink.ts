// 1D 舞台的画线：给每帧重画的东西用（卡片外框、箭头、小人），直接出 SVG 字符串，不经 React。
// 画布上不动的手绘线仍走 ../rough.tsx。颜色都从 ../theme.ts 来。

import rough from "roughjs";

const gen = rough.generator();

export const clamp = (v: number, a = 0, b = 1) => Math.min(b, Math.max(a, v));
export const mix = (a: number, b: number, p: number) => a + (b - a) * p;
export const easeOut = (p: number) => 1 - (1 - p) ** 3;
export type Pt = readonly [number, number];

/** 固定的伪随机（−0.5 – 0.5）：同一个 seed 画出来永远一样。 */
const rnd = (n: number) => {
  const x = Math.sin(n * 127.1 + 11.7) * 43758.5453;
  return x - Math.floor(x) - 0.5;
};
const f1 = (n: number) => n.toFixed(1);

/** 圆角矩形外框（手绘抖动），`w × h` 是元素大小。 */
export function boxPath(w: number, h: number, radius: number, seed: number, roughness = 1): string {
  const i = 2;
  const W = Math.max(0, w - i * 2);
  const H = Math.max(0, h - i * 2);
  const r = Math.max(1, Math.min(radius, W / 2, H / 2));
  const d = `M ${i + r} ${i} L ${i + W - r} ${i} Q ${i + W} ${i} ${i + W} ${i + r} L ${i + W} ${i + H - r} Q ${i + W} ${i + H} ${i + W - r} ${i + H} L ${i + r} ${i + H} Q ${i} ${i + H} ${i} ${i + H - r} L ${i} ${i + r} Q ${i} ${i} ${i + r} ${i} Z`;
  return roughPath(d, seed, roughness);
}

export function roughPath(d: string, seed: number, roughness = 1): string {
  return gen
    .toPaths(gen.path(d, { seed, stroke: "#000", strokeWidth: 1.3, roughness, bowing: 0.8, preserveVertices: true }))
    .map((p) => p.d)
    .join(" ");
}

/** 顺着几个点的一笔，微微发颤。 */
export function wobble(points: readonly Pt[], seed = 1, amp = 1): string {
  const q = points.map(([x, y], i): Pt => [x + rnd(seed * 7 + i * 3) * amp, y + rnd(seed * 13 + i * 5) * amp]);
  const [a, b] = q;
  let d = `M ${f1(a[0])} ${f1(a[1])}`;
  if (q.length === 2) {
    const bend = Math.min(5, Math.hypot(b[0] - a[0], b[1] - a[1]) * 0.05);
    return `${d} Q ${f1((a[0] + b[0]) / 2 + rnd(seed + 5) * bend)} ${f1((a[1] + b[1]) / 2 + rnd(seed + 9) * bend)} ${f1(b[0])} ${f1(b[1])}`;
  }
  for (let i = 1; i < q.length - 1; i++) {
    const e: Pt = i === q.length - 2 ? q[i + 1] : [(q[i][0] + q[i + 1][0]) / 2, (q[i][1] + q[i + 1][1]) / 2];
    d += ` Q ${f1(q[i][0])} ${f1(q[i][1])} ${f1(e[0])} ${f1(e[1])}`;
  }
  return d;
}

/** 手画的圈（收笔处稍微过头一点）。 */
export function ring(cx: number, cy: number, r: number, seed = 1, amp = 1): string {
  const n = 12;
  const pts: Pt[] = [];
  for (let i = 0; i <= n; i++) {
    const a = -1.9 + (i / n) * Math.PI * 2 * 1.06;
    pts.push([cx + Math.cos(a) * r, cy + Math.sin(a) * r]);
  }
  return wobble(pts, seed, amp);
}

export interface Pen {
  color: string;
  width?: number;
  fill?: string;
  dash?: string;
}

/** 画到 `p`（0–1）为止的一笔。 */
export function stroke(d: string, p: number, { color, width = 1.5, fill = "none", dash }: Pen): string {
  if (p <= 0) return "";
  const cut = dash ? `stroke-dasharray="${dash}" opacity="${f1(p)}"` : p < 1 ? `pathLength="1" stroke-dasharray="${p.toFixed(3)} 2"` : "";
  return `<path d="${d}" stroke="${color}" stroke-width="${width}" fill="${fill}" stroke-linecap="round" stroke-linejoin="round" ${cut}/>`;
}

/** 箭头的尖。`angle` 是线过来的方向（弧度）。 */
export function arrowHead(x: number, y: number, angle: number, seed: number, pen: Pen, size = 7): string {
  const side = (k: number): Pt => [x + Math.cos(angle + Math.PI + k) * size, y + Math.sin(angle + Math.PI + k) * size];
  const [ax, ay] = side(-0.45);
  const [bx, by] = side(0.45);
  const j = (n: number) => rnd(seed * 3 + n) * 0.6;
  return stroke(`M ${f1(ax + j(1))} ${f1(ay + j(2))} L ${f1(x)} ${f1(y)} L ${f1(bx + j(3))} ${f1(by + j(4))}`, 1, pen);
}

// ---- 抖动 ----

/** 在做的东西线条轻轻抖（每秒 BOIL_FPS 次换一个 seed），做完就定住。 */
export const BOIL_FPS = 7;
export const BOIL_SEEDS = 5;
/** 这一刻该用第几个 seed（1–5）；`still` 时是 0：定住的那个样子。 */
export const boilAt = (ms: number, still = false): number => (still ? 0 : 1 + (Math.floor((ms / 1000) * BOIL_FPS) % BOIL_SEEDS));

/** 云朵：一圈往外鼓的小弧。`n` 是几瓣。 */
export function ellipsePath(cx: number, cy: number, rx: number, ry: number, seed: number, n = 11): string {
  const at = (i: number): Pt => {
    const a = (i / n) * Math.PI * 2 - 0.4;
    return [cx + Math.cos(a) * rx * 0.86 + Math.sin(seed * 3 + i) * 0.8, cy + Math.sin(a) * ry * 0.86 + Math.cos(seed * 5 + i) * 0.8];
  };
  let prev = at(0);
  let d = `M ${f1(prev[0])} ${f1(prev[1])}`;
  for (let i = 1; i <= n; i++) {
    const p = i === n ? at(0) : at(i);
    const mx = (prev[0] + p[0]) / 2 - cx;
    const my = (prev[1] + p[1]) / 2 - cy;
    d += ` Q ${f1(cx + mx * 1.32)} ${f1(cy + my * 1.42)} ${f1(p[0])} ${f1(p[1])}`;
    prev = p;
  }
  return `${d} Z`;
}
