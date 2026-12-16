// 缓动与路径小工具（施工回放、导出视频共用）。改写自 Drawcast 的 src/player/motion.ts（MIT，Copyright (c) 2026 Jude Gao）。

export interface Pt {
  x: number;
  y: number;
}

export const clamp = (v: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, v));
export const lerp = (a: number, b: number, u: number) => a + (b - a) * u;
export const dist = (a: Pt, b: Pt) => Math.hypot(b.x - a.x, b.y - a.y);
export const progress = (t: number, t0: number, t1: number) => (t1 > t0 ? clamp((t - t0) / (t1 - t0), 0, 1) : t >= t0 ? 1 : 0);

/** 最小加加速度曲线：伸手去拿东西时那种钟形速度。 */
export const minJerk = (u: number) => {
  u = clamp(u, 0, 1);
  return u * u * u * (10 - 15 * u + 6 * u * u);
};

/** 带一点过冲的 minJerk：像手拖过拐角一点再落定。 */
export const dragEase = (u: number, overshoot = 0.06) => {
  u = clamp(u, 0, 1);
  return minJerk(u) + overshoot * u * u * Math.sin(Math.PI * u * u);
};

export const polylineLength = (pts: readonly Pt[]) => {
  let total = 0;
  for (let i = 1; i < pts.length; i++) total += dist(pts[i - 1], pts[i]);
  return total;
};

/** 折线走到长度比例 `u` 处的点。 */
export function pointAt(pts: readonly Pt[], u: number): Pt {
  if (pts.length === 0) return { x: 0, y: 0 };
  if (pts.length === 1) return pts[0];
  let left = clamp(u, 0, 1) * polylineLength(pts);
  for (let i = 1; i < pts.length; i++) {
    const d = dist(pts[i - 1], pts[i]);
    if (left <= d || i === pts.length - 1) {
      const k = d > 1e-9 ? clamp(left / d, 0, 1) : 0;
      return { x: lerp(pts[i - 1].x, pts[i].x, k), y: lerp(pts[i - 1].y, pts[i].y, k) };
    }
    left -= d;
  }
  return pts[pts.length - 1];
}

/** 折线从起点画到长度比例 `u`：经过的点，再加到达的那个点。 */
export function partialPolyline(pts: readonly Pt[], u: number): Pt[] {
  if (pts.length < 2) return [...pts];
  let left = clamp(u, 0, 1) * polylineLength(pts);
  const out = [pts[0]];
  for (let i = 1; i < pts.length; i++) {
    const d = dist(pts[i - 1], pts[i]);
    if (left >= d) {
      out.push(pts[i]);
      left -= d;
      continue;
    }
    const k = d > 1e-9 ? left / d : 0;
    out.push({ x: lerp(pts[i - 1].x, pts[i].x, k), y: lerp(pts[i - 1].y, pts[i].y, k) });
    break;
  }
  if (out.length === 1) out.push(pts[0]);
  return out;
}

function hexToRgb(hex: string): [number, number, number] | null {
  const m = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return null;
  const h = m[1].length === 3 ? m[1].replace(/./g, (c) => c + c) : m[1];
  return [parseInt(h.slice(0, 2), 16), parseInt(h.slice(2, 4), 16), parseInt(h.slice(4, 6), 16)];
}

/** 两个颜色之间插值；有一个不是 #rrggbb（比如 transparent）就到一半时换。 */
export function lerpColor(a: string, b: string, u: number): string {
  if (a === b) return a;
  const ca = hexToRgb(a);
  const cb = hexToRgb(b);
  if (!ca || !cb) return u < 0.5 ? a : b;
  const c = ca.map((v, i) => Math.round(lerp(v, cb[i], clamp(u, 0, 1))));
  return `#${c.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}
