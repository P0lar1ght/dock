// 手绘箭头（Excalidraw 的箭头）：不用 React Flow 的标准曲线——每条线按自己的 id 定一个
// 弯度、往一边鼓一点、起点在挂点附近错开一点，看着像随手画的；箭头顺着线末端的真实走向。
// 有说明文字的写在线中间（手写体，白底托着）。

import { memo } from "react";
import { EdgeLabelRenderer, Position, type Edge, type EdgeProps } from "@xyflow/react";
import { roughLine, seedOf } from "./rough";
import { ROUGHNESS, STROKE } from "./theme";

export type RoughEdgeData = {
  color: string;
  dashed?: boolean;
  width?: number;
  label?: string;
};
export type RoughEdgeType = Edge<RoughEdgeData, "rough">;

const OUT: Record<Position, [number, number]> = {
  [Position.Left]: [-1, 0],
  [Position.Right]: [1, 0],
  [Position.Top]: [0, -1],
  [Position.Bottom]: [0, 1],
};

/** 按 seed 取几个 0..1 的数（同一条线每次一样）。 */
function rand(seed: number, i: number): number {
  const x = Math.sin(seed * 0.0001 + i * 12.9898) * 43758.5453;
  return x - Math.floor(x);
}

type P = [number, number];

/** 一条随手画的三次曲线：起止点 + 两个控制点。 */
export function organic(id: string, s: P, sp: Position, t: P, tp: Position): { start: P; c1: P; c2: P; end: P } {
  const seed = seedOf(id);
  const [ox, oy] = OUT[sp];
  // 同一个挂点出来好几条线：起点沿着卡片边错开一点。
  const spread = (rand(seed, 1) - 0.5) * 22;
  const start: P = [s[0] + (oy !== 0 ? spread : 0), s[1] + (ox !== 0 ? spread : 0)];
  const end = t;
  const dx = end[0] - start[0];
  const dy = end[1] - start[1];
  const dist = Math.max(1, Math.hypot(dx, dy));
  // 弯度：沿出口方向伸出去的长度不一样。
  const k1 = dist * (0.22 + rand(seed, 2) * 0.28);
  const k2 = dist * (0.18 + rand(seed, 3) * 0.28);
  const [ix, iy] = OUT[tp];
  // 往一边鼓：垂直于起止连线挪控制点。
  const bow = dist * (rand(seed, 4) - 0.5) * 0.3;
  const nx = -dy / dist;
  const ny = dx / dist;
  const c1: P = [start[0] + ox * k1 + nx * bow, start[1] + oy * k1 + ny * bow];
  const c2: P = [end[0] + ix * k2 + nx * bow * 0.6, end[1] + iy * k2 + ny * bow * 0.6];
  return { start, c1, c2, end };
}

/** 箭头两翼：顺着线末端的走向往回退 `len`，左右张开。 */
function arrowHead(end: P, from: P, len = 11): string {
  let dx = end[0] - from[0];
  let dy = end[1] - from[1];
  const d = Math.hypot(dx, dy) || 1;
  dx /= d;
  dy /= d;
  const bx = end[0] - dx * len;
  const by = end[1] - dy * len;
  const px = -dy * len * 0.55;
  const py = dx * len * 0.55;
  return `M ${bx + px} ${by + py} L ${end[0]} ${end[1]} L ${bx - px} ${by - py}`;
}

const r = (n: number) => Math.round(n);

export const RoughEdge = memo(function RoughEdge({ id, sourceX, sourceY, sourcePosition, targetX, targetY, targetPosition, data }: EdgeProps<RoughEdgeType>) {
  const color = data?.color ?? "#868e96";
  const width = data?.width ?? STROKE.edge;
  const seed = seedOf(id);
  // 取整再算：拖动时坐标抖小数，不取整 roughjs 的缓存全是一次性的。
  const { start, c1, c2, end } = organic(id, [r(sourceX), r(sourceY)], sourcePosition, [r(targetX), r(targetY)], targetPosition);
  const d = `M ${r(start[0])} ${r(start[1])} C ${r(c1[0])} ${r(c1[1])}, ${r(c2[0])} ${r(c2[1])}, ${end[0]} ${end[1]}`;
  const line = roughLine(d, seed, color, width, ROUGHNESS.edge + 0.2);
  const head = roughLine(arrowHead(end, c2), seed + 1, color, width, 0.6);
  // 线中间（贝塞尔 t = 0.5）放说明。
  const mx = 0.125 * start[0] + 0.375 * c1[0] + 0.375 * c2[0] + 0.125 * end[0];
  const my = 0.125 * start[1] + 0.375 * c1[1] + 0.375 * c2[1] + 0.125 * end[1];
  return (
    <>
      {line.map((l, i) => (
        <path key={`l${i}`} d={l.d} fill="none" stroke={l.stroke} strokeWidth={l.strokeWidth} strokeLinecap="round" strokeDasharray={data?.dashed ? "8 7" : undefined} />
      ))}
      {head.map((l, i) => (
        <path key={`h${i}`} d={l.d} fill="none" stroke={l.stroke} strokeWidth={l.strokeWidth} strokeLinecap="round" strokeLinejoin="round" />
      ))}
      {data?.label && (
        <EdgeLabelRenderer>
          <div
            className="sw-hand pointer-events-none absolute max-w-[220px] truncate rounded bg-white/90 px-1.5 text-[14px] leading-[1.4] text-ink-3"
            style={{ transform: `translate(-50%, -50%) translate(${mx}px, ${my}px)` }}
          >
            {data.label}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
});
