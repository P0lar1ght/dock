// 手绘箭头（Excalidraw 的箭头）：React Flow 算好贝塞尔曲线，roughjs 把它画成手绘线，
// 终点补一个箭头；有说明文字的写在线中间（手写体，白底托着）。

import { memo } from "react";
import { EdgeLabelRenderer, getBezierPath, Position, type Edge, type EdgeProps } from "@xyflow/react";
import { roughLine, seedOf } from "./rough";

export type RoughEdgeData = {
  color: string;
  dashed?: boolean;
  width?: number;
  label?: string;
};
export type RoughEdgeType = Edge<RoughEdgeData, "rough">;

/** 箭头两翼：沿终点进来的方向往回退 `len`，左右张开。 */
function arrowHead(x: number, y: number, pos: Position, len = 11): string {
  // 终点挂在目标的哪一边，箭头就朝哪个方向指进去。
  const dir = { [Position.Left]: [1, 0], [Position.Right]: [-1, 0], [Position.Top]: [0, 1], [Position.Bottom]: [0, -1] }[pos];
  const [dx, dy] = dir;
  const bx = x - dx * len;
  const by = y - dy * len;
  const px = -dy * len * 0.55;
  const py = dx * len * 0.55;
  return `M ${bx + px} ${by + py} L ${x} ${y} L ${bx - px} ${by - py}`;
}

export const RoughEdge = memo(function RoughEdge({ id, sourceX, sourceY, sourcePosition, targetX, targetY, targetPosition, data }: EdgeProps<RoughEdgeType>) {
  const color = data?.color ?? "#868e96";
  const width = data?.width ?? 1.4;
  const [path, labelX, labelY] = getBezierPath({ sourceX, sourceY, sourcePosition, targetX, targetY, targetPosition, curvature: 0.3 });
  const seed = seedOf(id);
  // 四舍五入再交给 roughjs：拖动时坐标抖小数，不取整缓存全是一次性的。
  const key = (n: number) => Math.round(n);
  const [p] = getBezierPath({
    sourceX: key(sourceX),
    sourceY: key(sourceY),
    sourcePosition,
    targetX: key(targetX),
    targetY: key(targetY),
    targetPosition,
    curvature: 0.3,
  });
  const line = roughLine(p, seed, color, width, 0.8);
  const head = roughLine(arrowHead(key(targetX), key(targetY), targetPosition), seed + 1, color, width, 0.6);
  return (
    <>
      {/* 看不见的粗线：悬停范围；真正的线是下面的手绘线。 */}
      <path d={path} fill="none" stroke="transparent" strokeWidth={12} />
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
            style={{ transform: `translate(-50%, -50%) translate(${labelX}px, ${labelY}px)` }}
          >
            {data.label}
          </div>
        </EdgeLabelRenderer>
      )}
    </>
  );
});
