// 手绘描边：roughjs 把圆角矩形画成手绘线（Excalidraw 同款画法），只画线、不画填充——
// 底色交给 CSS（清楚、跟主题走）。seed 按 id 定死：重画时线条不抖。生成的路径按参数缓存。

import rough from "roughjs";
import { memo } from "react";

const gen = rough.generator();
type Paths = { d: string; stroke: string; strokeWidth: number }[];
const cache = new Map<string, Paths>();
/** 缓存上限：卡片尺寸固定，条目主要随「id × 状态色」增长；超了整份清掉重算。 */
const CACHE_MAX = 600;

/** 字符串 → 稳定的正整数 seed（FNV-1a）。 */
export function seedOf(id: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return (h >>> 0) % 2147483646 + 1;
}

/** 圆角矩形的 SVG 路径（往里缩 `inset`，免得手绘线的抖动被裁掉）。 */
function roundedRect(w: number, h: number, r: number, inset: number): string {
  const x = inset;
  const y = inset;
  const W = Math.max(0, w - inset * 2);
  const H = Math.max(0, h - inset * 2);
  const R = Math.min(r, W / 2, H / 2);
  return [
    `M ${x + R} ${y}`,
    `L ${x + W - R} ${y}`,
    `Q ${x + W} ${y} ${x + W} ${y + R}`,
    `L ${x + W} ${y + H - R}`,
    `Q ${x + W} ${y + H} ${x + W - R} ${y + H}`,
    `L ${x + R} ${y + H}`,
    `Q ${x} ${y + H} ${x} ${y + H - R}`,
    `L ${x} ${y + R}`,
    `Q ${x} ${y} ${x + R} ${y}`,
    "Z",
  ].join(" ");
}

function paths(w: number, h: number, seed: number, stroke: string, strokeWidth: number, radius: number, roughness: number): Paths {
  const key = `${w}|${h}|${seed}|${stroke}|${strokeWidth}|${radius}|${roughness}`;
  const hit = cache.get(key);
  if (hit) return hit;
  if (cache.size >= CACHE_MAX) cache.clear();
  const drawable = gen.path(roundedRect(w, h, radius, strokeWidth + 2), {
    seed,
    stroke,
    strokeWidth,
    roughness,
    bowing: 0.8,
    preserveVertices: true,
  });
  const out = gen.toPaths(drawable).map((p) => ({ d: p.d, stroke: p.stroke, strokeWidth: p.strokeWidth }));
  cache.set(key, out);
  return out;
}

/** 盖在元素上的一圈手绘边（不接收指针）。父元素要 `relative`。 */
export const RoughBorder = memo(function RoughBorder({
  width,
  height,
  seed,
  stroke,
  strokeWidth = 1.5,
  radius = 16,
  roughness = 1.1,
  dashed = false,
}: {
  width: number;
  height: number;
  seed: number;
  stroke: string;
  strokeWidth?: number;
  radius?: number;
  roughness?: number;
  dashed?: boolean;
}) {
  if (width <= 0 || height <= 0) return null;
  return (
    <svg
      aria-hidden
      className="pointer-events-none absolute inset-0 overflow-visible"
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
    >
      {paths(width, height, seed, stroke, strokeWidth, radius, roughness).map((p, i) => (
        <path
          key={i}
          d={p.d}
          stroke={p.stroke}
          strokeWidth={p.strokeWidth}
          strokeDasharray={dashed ? "10 8" : undefined}
          strokeLinecap="round"
          fill="none"
        />
      ))}
    </svg>
  );
});
