// 手绘线：roughjs 画（Excalidraw 同款画法）。形状只画线和可选的斜线填充（hachure）——
// 实底交给 CSS（清楚、跟主题走）。seed 按 id 定死：重画时线条不抖。生成的路径按参数缓存。

import rough from "roughjs";
import { memo, useRef } from "react";
import { useDraw } from "./pen";
import { ex } from "./theme";

const gen = rough.generator();
type Paths = { d: string; stroke: string; strokeWidth: number; fill: string }[];
const cache = new Map<string, Paths>();
/** 缓存上限：卡片尺寸固定，条目主要随「id × 状态色」增长；超了整份清掉重算。 */
const CACHE_MAX = 1200;

/** 字符串 → 稳定的正整数 seed（FNV-1a）。 */
export function seedOf(id: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 0x01000193);
  }
  return ((h >>> 0) % 2147483646) + 1;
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

const toPaths = (d: ReturnType<typeof gen.path>): Paths =>
  gen.toPaths(d).map((p) => ({ d: p.d, stroke: p.stroke, strokeWidth: p.strokeWidth, fill: p.fill ?? "none" }));

function cached(key: string, make: () => Paths): Paths {
  const hit = cache.get(key);
  if (hit) return hit;
  if (cache.size >= CACHE_MAX) cache.clear();
  const out = make();
  cache.set(key, out);
  return out;
}

export interface ShapeStyle {
  shape?: "rect" | "ellipse";
  seed: number;
  stroke: string;
  strokeWidth?: number;
  radius?: number;
  roughness?: number;
  /** 斜线填充的颜色（Excalidraw 的 hachure）；不给就不填。 */
  hachure?: string;
  hachureGap?: number;
}

function shapePaths(w: number, h: number, s: ShapeStyle): Paths {
  const { shape = "rect", seed, stroke, strokeWidth = 1.5, radius = 14, roughness = 1.1, hachure, hachureGap = 7 } = s;
  const key = `${shape}|${w}|${h}|${seed}|${stroke}|${strokeWidth}|${radius}|${roughness}|${hachure ?? ""}|${hachureGap}`;
  return cached(key, () => {
    const inset = strokeWidth + 2;
    const opts = {
      seed,
      stroke,
      strokeWidth,
      roughness,
      bowing: 0.8,
      preserveVertices: true,
      fill: hachure,
      fillStyle: "hachure" as const,
      fillWeight: 1,
      hachureGap,
      hachureAngle: -41,
    };
    const drawable =
      shape === "ellipse"
        ? gen.ellipse(w / 2, h / 2, w - inset * 2, h - inset * 2, opts)
        : gen.path(roundedRect(w, h, radius, inset), opts);
    return toPaths(drawable);
  });
}

/** 盖在元素上的一个手绘形状（不接收指针）。父元素要 `relative`。 */
export const RoughShape = memo(function RoughShape({
  width,
  height,
  dashed = false,
  className = "",
  drawKey,
  ...style
}: ShapeStyle & { width: number; height: number; dashed?: boolean; className?: string; drawKey?: string }) {
  const ref = useRef<SVGSVGElement>(null);
  // 第一次出现（画布铺开之后）由笔画出来（pen.tsx）。
  useDraw(ref, drawKey);
  if (width <= 0 || height <= 0) return null;
  return (
    <svg
      ref={ref}
      aria-hidden
      className={`pointer-events-none absolute inset-0 overflow-visible ${className}`}
      width={width}
      height={height}
      viewBox={`0 0 ${width} ${height}`}
    >
      {shapePaths(width, height, style).map((p, i) => (
        <path
          key={i}
          d={p.d}
          stroke={p.stroke}
          strokeWidth={p.strokeWidth}
          // 斜线填充那几条（颜色是填充色）不跟着虚：只有外框虚。
          strokeDasharray={dashed && p.stroke === style.stroke ? "9 7" : undefined}
          strokeLinecap="round"
          fill="none"
        />
      ))}
    </svg>
  );
});

/** 一条手绘线（任意 SVG 路径，画布坐标），给连线用。 */
export function roughLine(d: string, seed: number, stroke: string, strokeWidth: number, roughness = 0.9): Paths {
  return cached(`line|${d}|${seed}|${stroke}|${strokeWidth}|${roughness}`, () =>
    toPaths(gen.path(d, { seed, stroke, strokeWidth, roughness, bowing: 1, preserveVertices: true })),
  );
}

/** 手绘的下划线（标题下面那一笔）。 */
export const RoughUnderline = memo(function RoughUnderline({ width, seed, stroke = ex("#1e1e1e") }: { width: number; seed: number; stroke?: string }) {
  const d = `M 2 4 Q ${width / 2} ${1} ${width - 2} 5`;
  return (
    <svg aria-hidden className="pointer-events-none block overflow-visible" width={width} height={8}>
      {roughLine(d, seed, stroke, 1.6, 1.2).map((p, i) => (
        <path key={i} d={p.d} stroke={p.stroke} strokeWidth={p.strokeWidth} strokeLinecap="round" fill="none" />
      ))}
    </svg>
  );
});
