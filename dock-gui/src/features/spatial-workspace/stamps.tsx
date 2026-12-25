// 手绘素材：白板 MCP App 内置的开源 Excalidraw 素材库（dock-mcp-apps/assets/stamps.json，#349 引入）
// 挑了 24 个（火柴人、工具图标）放进 stamps.json，这里用 roughjs 按 Excalidraw 的元素画成 SVG。
// 只认素材里出现的几种元素：矩形、椭圆、菱形、线、自由笔、文字。seed 按素材 id + 序号定死，重画不抖。

import { memo, useRef } from "react";
import { useDraw } from "./pen";
import rough from "roughjs";
import data from "./stamps.json";
import { seedOf } from "./rough";
import { exAny } from "./theme";

interface El {
  type: string;
  x: number;
  y: number;
  width: number;
  height: number;
  strokeColor?: string;
  backgroundColor?: string;
  fillStyle?: string;
  strokeWidth?: number;
  strokeStyle?: string;
  roughness?: number;
  opacity?: number;
  points?: [number, number][];
  text?: string;
  fontSize?: number;
  baseline?: number;
  strokeSharpness?: string;
}
type Stamp = { w: number; h: number; el: El[] };
const STAMPS = data as unknown as Record<string, Stamp>;

export type StampId = keyof typeof data;

const gen = rough.generator();
type Part =
  | { kind: "path"; d: string; stroke: string; strokeWidth: number; fill: string; dash?: string; opacity: number }
  | { kind: "text"; x: number; y: number; text: string; size: number; color: string; opacity: number };
const cache = new Map<string, Part[]>();

const visible = (c: string | undefined) => !!c && c !== "transparent";

function draw(id: string): Part[] {
  const hit = cache.get(id);
  if (hit) return hit;
  const stamp = STAMPS[id];
  const out: Part[] = [];
  if (!stamp) return out;
  stamp.el.forEach((e, i) => {
    const opacity = (e.opacity ?? 100) / 100;
    // 素材里写死的颜色（多是黑墨）：深色主题按 Excalidraw 深色换（见 theme.ts 的 excalidrawDark）。
    const stroke = exAny(e.strokeColor ?? "#1e1e1e");
    if (e.type === "text") {
      out.push({ kind: "text", x: e.x, y: e.y + (e.baseline ?? e.fontSize ?? 16), text: e.text ?? "", size: e.fontSize ?? 16, color: stroke, opacity });
      return;
    }
    if (e.type === "freedraw") {
      // 自由笔不抖：按点连成一条圆头线。
      const pts = e.points ?? [];
      if (!pts.length) return;
      const d = pts.map(([px, py], k) => `${k ? "L" : "M"} ${e.x + px} ${e.y + py}`).join(" ");
      out.push({ kind: "path", d, stroke, strokeWidth: (e.strokeWidth ?? 1) * 1.6, fill: "none", opacity });
      return;
    }
    const fill = e.backgroundColor && visible(e.backgroundColor) ? exAny(e.backgroundColor) : undefined;
    const opts = {
      seed: seedOf(`${id}#${i}`),
      stroke,
      strokeWidth: e.strokeWidth ?? 1,
      roughness: e.roughness ?? 1,
      fill,
      fillStyle: (e.fillStyle as "hachure" | "cross-hatch" | "solid") ?? "hachure",
      fillWeight: (e.strokeWidth ?? 1) / 2,
      hachureGap: 4,
    };
    let drawable;
    if (e.type === "rectangle") drawable = gen.rectangle(e.x, e.y, e.width, e.height, opts);
    else if (e.type === "ellipse") drawable = gen.ellipse(e.x + e.width / 2, e.y + e.height / 2, e.width, e.height, opts);
    else if (e.type === "diamond")
      drawable = gen.polygon(
        [
          [e.x + e.width / 2, e.y],
          [e.x + e.width, e.y + e.height / 2],
          [e.x + e.width / 2, e.y + e.height],
          [e.x, e.y + e.height / 2],
        ],
        opts,
      );
    else if (e.type === "line" || e.type === "arrow") {
      const pts = (e.points ?? []).map(([px, py]) => [e.x + px, e.y + py] as [number, number]);
      if (pts.length < 2) return;
      const [fx, fy] = pts[0];
      const [lx, ly] = pts[pts.length - 1];
      const closed = pts.length > 2 && Math.hypot(fx - lx, fy - ly) < 1;
      if (closed && fill) drawable = gen.polygon(pts, opts);
      else if (e.strokeSharpness === "round" && pts.length > 2) drawable = gen.curve(pts, { ...opts, fill: undefined });
      else drawable = gen.linearPath(pts, { ...opts, fill: undefined });
    } else return;
    for (const p of gen.toPaths(drawable)) {
      out.push({
        kind: "path",
        d: p.d,
        stroke: p.stroke,
        strokeWidth: p.strokeWidth,
        fill: p.fill ?? "none",
        dash: e.strokeStyle === "dotted" ? "1.5 4" : e.strokeStyle === "dashed" ? "6 5" : undefined,
        opacity,
      });
    }
  });
  cache.set(id, out);
  return out;
}

/** 一个手绘素材，按高度缩放（宽度跟着素材比例）。 */
export const StampIcon = memo(function StampIcon({ id, height, className = "", drawKey }: { id: StampId; height: number; className?: string; drawKey?: string }) {
  const stamp = STAMPS[id];
  const ref = useRef<SVGSVGElement>(null);
  // 给了 drawKey 的（会话 / 子代理的小人）第一次出现时由笔画出来（pen.tsx）。
  useDraw(ref, drawKey);
  if (!stamp) return null;
  // 四周留一点：手绘线会抖出外框。
  const pad = 4;
  const vw = stamp.w + pad * 2;
  const vh = stamp.h + pad * 2;
  return (
    <svg ref={ref} aria-hidden className={`shrink-0 overflow-visible ${className}`} height={height} width={(height * vw) / vh} viewBox={`${-pad} ${-pad} ${vw} ${vh}`}>
      {draw(id).map((p, i) =>
        p.kind === "text" ? (
          <text key={i} x={p.x} y={p.y} fontSize={p.size} fill={p.color} opacity={p.opacity} className="sw-hand">
            {p.text}
          </text>
        ) : (
          <path
            key={i}
            d={p.d}
            stroke={p.stroke}
            strokeWidth={p.strokeWidth}
            fill={p.fill}
            opacity={p.opacity}
            strokeDasharray={p.dash}
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        ),
      )}
    </svg>
  );
});

/** 工具 → 手绘图标：按工具名猜它在干嘛（终端、文件、浏览器、代码…）。 */
export function stampForTool(name: string): StampId {
  const n = name.toLowerCase();
  if (/^mcp_canvas__/.test(n)) return "arch/docs";
  if (/bash|shell|exec|terminal|job|monitor/.test(n)) return "logo/terminal";
  if (/web_search|x_search|browser|navigate|click|screenshot|page/.test(n)) return "arch/web-globe";
  if (/web_fetch|fetch|search_web|http|url/.test(n)) return "sys/cloud";
  if (/git|pr_|pull|commit/.test(n)) return "logo/github";
  if (/docker|container/.test(n)) return "logo/docker";
  if (/memory|db|sql|store/.test(n)) return "logo/database";
  if (/edit|write|patch|apply/.test(n)) return "logo/code";
  if (/read|file|grep|glob|list|lsp/.test(n)) return "arch/docs";
  if (/json|config/.test(n)) return "logo/json";
  if (/permission|approval|auth|secret/.test(n)) return "logo/lock";
  if (/python|rhai|workflow|script/.test(n)) return "logo/python";
  if (/task|agent|subagent/.test(n)) return "person/child";
  if (/computer|cua/.test(n)) return "logo/cpu";
  return "logo/code";
}
