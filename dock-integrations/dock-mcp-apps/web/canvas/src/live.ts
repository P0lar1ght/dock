// Agent 还在写参数时的预览（宿主发来的 tool-input-partial / tool-input）：算出要画的草稿骨架、
// 要动的现有图形、Agent 光标停在哪。纯函数，不碰 Excalidraw（Node 自带 test 直接跑：npm test）。
//
// - 规范不说是哪颗工具，按参数的形状认：`add/update/delete/clear` 是 canvas_edit，
//   `nodes/edges` 是 canvas_graph，带 `ids` / `id` 的是排版类工具；
// - 草稿的位置照服务器算（scene.rs 的 add_one / free_slot / graph_positions），结果到了换成真的
//   不会跳；还在写（`final` 为假）时数组最后一项可能没写完，先不画；
// - 草稿 id 带 LIVE_PREFIX：不存回服务器、不交给模型，结果到了整批换掉。

import { ACTOR_H, ACTOR_W, isProp, isRole, lookOf, propSize } from "dock-core/sketch";
import type { El } from "./geometry";

/* eslint-disable @typescript-eslint/no-explicit-any */
export const LIVE_PREFIX = "dock-live:";
export const isLive = (e: { id: string }) => e.id.startsWith(LIVE_PREFIX);

/** 判断工具参数里的 `page` 查询（可为 id 或标题）是否指向当前激活页；未传则视为当前页。 */
export function matchesPageQuery(query: unknown, currentId: string, pages: readonly { id: string; title: string }[]): boolean {
  if (typeof query !== "string" || !query.trim()) return true;
  const q = query.trim();
  if (q === currentId) return true;
  const cur = pages.find((p) => p.id === currentId);
  return !!cur && cur.title === q;
}

// 与 dock-integrations/dock-mcp-apps/src/canvas/scene.rs 同步。
const GAP = 60;
const DEFAULT_W = 180;
const DEFAULT_H = 80;
const GRAPH_W = 200;
const GRAPH_H = 80;
const GRAPH_GAP_X = 60;
const GRAPH_GAP_Y = 80;
const SHAPES = ["rectangle", "ellipse", "diamond", "text", "arrow", "line", "stamp"];
const NODE_SHAPES = ["rectangle", "ellipse", "diamond", "text", "stamp", "actor", "prop"];

// 与 assets/stamps.json 中的默认尺寸保持一致，用于流式草稿排版和光标落点预测。
const STAMP_SIZES: Record<string, [number, number]> = {
  "sys/app-server": [120.0, 117.7], "sys/multi-server": [130.0, 127.6], "sys/gateway-bar": [160.0, 33.6], "sys/multi-bar": [165.0, 44.0],
  "sys/db-empty": [80.5, 105.0], "sys/relational-db": [115.4, 120.0], "sys/object-storage": [120.0, 109.1], "sys/cold-storage": [107.2, 120.0],
  "sys/document-db": [113.1, 120.0], "sys/columnar-db": [108.5, 120.0], "sys/graph-db": [83.9, 120.0], "sys/stack-storage": [89.1, 120.0],
  "sys/cache": [140.0, 102.5], "sys/auth": [120.0, 119.7], "sys/dns": [130.0, 76.6], "sys/load-balancer": [51.8, 150.0],
  "sys/message-queue": [125.0, 150.0], "sys/pipeline": [145.0, 38.7], "sys/cloud": [145.0, 85.4], "sys/cdn": [145.0, 71.9],
  "sys/archive": [115.0, 97.7], "sys/mobile": [80.8, 145.0], "sys/web-app": [145.0, 112.9], "logo/terminal": [110.0, 88.6],
  "logo/database": [85.0, 110.0], "logo/docker": [125.0, 87.0], "logo/json": [100.0, 115.0], "logo/kubernetes": [110.0, 107.7],
  "logo/redis": [110.0, 86.9], "logo/nginx": [96.1, 110.0], "logo/rabbitmq": [107.7, 110.0], "logo/cpu": [88.7, 110.0],
  "logo/lock": [105.0, 105.0], "logo/router": [110.0, 110.0], "logo/code": [110.0, 78.0], "logo/postgres": [109.6, 110.0],
  "logo/github": [110.0, 110.0], "logo/server-rack": [115.0, 56.2], "logo/python": [105.1, 110.0], "logo/browser": [120.0, 80.2],
  "logo/dns-globe": [110.0, 110.0], "arch/hex-service": [105.0, 93.5], "arch/blue-db": [91.4, 115.0], "arch/layer-stack": [110.0, 69.1],
  "arch/green-pipe": [111.3, 120.0], "arch/docs": [75.1, 105.0], "arch/web-globe": [120.0, 71.2], "arch/mobile-cards": [75.2, 115.0],
};

function resolveStampBox(stampName: string | null, wArg: number | null, hArg: number | null): [number, number] {
  const base: [number, number] = (stampName ? STAMP_SIZES[stampName] : undefined) ?? [115, 110];
  if (wArg !== null && hArg !== null) return [wArg, hArg];
  if (wArg !== null) return [wArg, Math.max(20, Math.round((wArg * (base[1] / Math.max(base[0], 1))) * 10) / 10)];
  if (hArg !== null) return [Math.max(20, Math.round((hArg * (base[0] / Math.max(base[1], 1))) * 10) / 10), hArg];
  return base;
}

export interface LivePlan {
  /** 草稿骨架（`convertToExcalidrawElements` 的输入），id 带 LIVE_PREFIX。 */
  skeletons: Record<string, any>[];
  /** 这次调用要动的现有图形（高亮成 Agent 选中的样子）。 */
  targets: string[];
  /** Agent 光标停在哪（场景坐标）；`null` = 还不知道。 */
  pointer: { x: number; y: number } | null;
  /** 一句话：Agent 在干什么。 */
  status: string;
  /** 镜头跟着这几个草稿，而不是缩到看全部。 */
  focus?: string[];
}

interface Frame {
  id: string;
  x: number;
  y: number;
  w: number;
  h: number;
}

const num = (v: unknown): number | null => (typeof v === "number" && Number.isFinite(v) ? v : null);
const str = (v: unknown): string | null => (typeof v === "string" && v.trim() ? v.trim() : null);
const list = (v: unknown): unknown[] => {
  if (Array.isArray(v)) return v;
  if (v && typeof v === "object") {
    // 服务器也认的 `{item: [...]}` 包装（模型常这么写）。
    const values = Object.values(v as Record<string, unknown>);
    if (values.length === 1 && Array.isArray(values[0])) return values[0];
    // 单个对象当一项（服务器同样收下：分步讲解里 `"add": { ... }` 就是这么写的）。
    return [v];
  }
  // 单个 id 写成字符串。
  if (typeof v === "string" && v.trim()) return [v];
  return [];
};
const obj = (v: unknown): Record<string, any> => (v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, any>) : {});

function frameOf(e: El): Frame {
  return { id: e.id, x: e.x ?? 0, y: e.y ?? 0, w: Math.abs(e.width ?? 0), h: Math.abs(e.height ?? 0) };
}

/** 现有内容 + 已经排好的草稿的外框（服务器 `Scene::bounds`）。 */
function bounds(frames: readonly Frame[]): { left: number; top: number; right: number; bottom: number } | null {
  if (frames.length === 0) return null;
  let left = Infinity;
  let top = Infinity;
  let right = -Infinity;
  let bottom = -Infinity;
  for (const f of frames) {
    left = Math.min(left, f.x);
    top = Math.min(top, f.y);
    right = Math.max(right, f.x + f.w);
    bottom = Math.max(bottom, f.y + f.h);
  }
  return { left, top, right, bottom };
}

/** 服务器 `free_slot`：现有内容右边起，横着找一块不撞的空地。 */
function freeSlot(frames: readonly Frame[], w: number, h: number): [number, number] {
  const b = bounds(frames);
  const [sx, sy] = b ? [b.right + GAP * 2, b.top] : [100, 100];
  const ww = Math.max(w, 24);
  const hh = Math.max(h, 24);
  const hits = (x: number, y: number) => frames.some((f) => x < f.x + f.w && x + ww > f.x && y < f.y + f.h && y + hh > f.y);
  let y = sy;
  for (let row = 0; row < 200; row++) {
    for (let x = sx; x < sx + 6000; x += GAP) if (!hits(x, y)) return [x, y];
    y += hh + GAP;
  }
  return [sx, y];
}

/** 服务器 `connect`：箭头从 a 的边指向 b 的边。两个中心重合时回 null。 */
function connect(a: Frame, b: Frame): { x: number; y: number; width: number; height: number; points: number[][] } | null {
  const GAP_END = 8;
  const [ax, ay, aw, ah] = [a.x + a.w / 2, a.y + a.h / 2, a.w / 2, a.h / 2];
  const [bx, by, bw, bh] = [b.x + b.w / 2, b.y + b.h / 2, b.w / 2, b.h / 2];
  const [dx, dy] = [bx - ax, by - ay];
  const len = Math.hypot(dx, dy);
  if (len < 1) return null;
  const [ux, uy] = [dx / len, dy / len];
  const exit = (hw: number, hh: number) => Math.min(Math.abs(ux) > 1e-9 ? hw / Math.abs(ux) : Infinity, Math.abs(uy) > 1e-9 ? hh / Math.abs(uy) : Infinity);
  let ta = exit(aw, ah) + GAP_END;
  let tb = exit(bw, bh) + GAP_END;
  if (ta + tb >= len) ta = tb = len * 0.4;
  const [sx, sy] = [ax + ux * ta, ay + uy * ta];
  const [ex, ey] = [bx - ux * tb, by - uy * tb];
  return { x: sx, y: sy, width: Math.abs(ex - sx), height: Math.abs(ey - sy), points: [[0, 0], [ex - sx, ey - sy]] };
}

const COLOR = /^(#([0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})|transparent|[A-Za-z]{1,20})$/;

const PALETTE: Record<string, [string, string]> = {
  blue: ["#1971c2", "#a5d8ff"],
  violet: ["#7048e8", "#d0bfff"],
  purple: ["#7048e8", "#d0bfff"],
  green: ["#2f9e44", "#b2f2bb"],
  teal: ["#0c8599", "#c3fae8"],
  cyan: ["#0c8599", "#c3fae8"],
  orange: ["#f08c00", "#ffd8a8"],
  yellow: ["#f59f00", "#fff3bf"],
  amber: ["#f59f00", "#fff3bf"],
  red: ["#e03131", "#ffc9c9"],
  pink: ["#c2255c", "#fcc2d7"],
  gray: ["#495057", "#e9ecef"],
  grey: ["#495057", "#e9ecef"],
  black: ["#1e1e1e", "transparent"],
};

export function resolveColorHex(raw: unknown): string | null {
  const s = str(raw);
  if (!s) return null;
  const hit = PALETTE[s.toLowerCase()];
  if (hit) return hit[0];
  return COLOR.test(s) ? s : null;
}

/** 服务器 `style_into`：Agent 的叫法 → Excalidraw 字段。认不出的颜色不画（服务器会报错）。 */
function style(s: Record<string, any>, shape: Record<string, any>) {
  const sem = str(shape.color);
  if (sem) {
    const pair = PALETTE[sem.toLowerCase()];
    if (pair) {
      s.strokeColor = pair[0];
      s.backgroundColor = pair[1];
      if (pair[1] !== "transparent") s.fillStyle = "solid";
    }
  }
  const stroke = str(shape.stroke);
  if (stroke && COLOR.test(stroke)) s.strokeColor = stroke;
  const fill = str(shape.fill);
  if (fill && COLOR.test(fill)) {
    s.backgroundColor = fill;
    if (fill !== "transparent") s.fillStyle = "solid";
  }
  const line = str(shape.strokeStyle);
  if (line && ["solid", "dashed", "dotted"].includes(line)) s.strokeStyle = line;
  const sw = num(shape.strokeWidth);
  if (sw !== null && sw >= 0 && sw <= 20) s.strokeWidth = sw;
  const op = num(shape.opacity);
  if (op !== null && op >= 0 && op <= 100) s.opacity = op;
  if (shape.roundness !== undefined) {
    const r = shape.roundness;
    if (r === true || (typeof r === "string" && ["round", "rounded", "adaptive"].includes(r.trim().toLowerCase()))) {
      s.roundness = { type: 3 };
    } else if (typeof r === "string" && r.trim().toLowerCase() === "proportional") {
      s.roundness = { type: 2 };
    } else if (r === false || r === null || (typeof r === "string" && ["sharp", "none"].includes(r.trim().toLowerCase()))) {
      s.roundness = null;
    } else if (r && typeof r === "object" && typeof (r as any).type === "number") {
      s.roundness = r;
    }
  }
  for (const key of ["startArrowhead", "endArrowhead"] as const) {
    const v = shape[key];
    if (v === null) s[key] = null;
    else if (typeof v === "string") {
      const t = v.trim().toLowerCase();
      if (t === "none" || t === "null") s[key] = null;
      else if (["arrow", "bar", "dot", "triangle"].includes(t)) s[key] = t;
    }
  }
}

/** 旧的火柴人图章是谁（服务器 figures.rs 的 from_stamp）。 */
const PERSON: Record<string, string> = { gentleman: "man", guy: "man", girl: "girl", elder: "grandpa", child: "kid" };
/**
 * 人物 / 物件（`type: "actor" | "prop"`，简写 `actor: "dev"`；老写法的图章 `person/…` 也是人物）→ 长什么样、多大。
 * `feet`：给的 x / y 是脚底中点，不是左上角。
 */
function figureOf(shape: Record<string, any>): { custom: Record<string, any>; w: number; h: number; feet: boolean } | null {
  const kind = str(shape.type);
  const stamp = str(shape.stamp);
  const person = stamp?.startsWith("person/") ? stamp.slice(7) : null;
  const k = num(shape.size) ?? 1;
  if (kind === "actor" || person || (!kind && str(shape.actor))) {
    const said = person ? (PERSON[person] ?? "me") : (str(shape.role) ?? str(shape.actor) ?? "me");
    const role = isRole(said) ? said : "me";
    const spec = Object.fromEntries(["pose", "mood", "hold", "flip"].flatMap((f) => (shape[f] === undefined ? [] : [[f, shape[f]]])));
    const own = person ? (num(shape.height) ?? 115) / ACTOR_H : lookOf(role).size * k;
    return { custom: { dockActor: { role, ...spec } }, w: ACTOR_W * own, h: ACTOR_H * own, feet: !person };
  }
  const what = str(shape.kind) ?? str(shape.prop);
  if ((kind && kind !== "prop") || !what || !isProp(what)) return null;
  const size = propSize(what);
  return { custom: { dockProp: { kind: what, ...(str(shape.mood) ? { mood: str(shape.mood) } : {}) } }, w: size.w * k, h: size.h * k, feet: true };
}

/** 一个要加的图形 → 草稿骨架（服务器 `add_one`）。认不出的类型回 null。 */
function addShape(shape: Record<string, any>, index: number, frames: Frame[], byId: Map<string, Frame>): Record<string, any> | null {
  const stampId = str(shape.stamp);
  const rawKind = str(shape.type);
  // 服务器算几何的新类型（函数图像、扇区、坐标轴、公式、图片）：草稿只画个占位，结果到了换成真的。
  if (rawKind === "line" && shape.fn !== undefined) return null;
  if (rawKind === "slice" || rawKind === "axes") return null;
  const figure = figureOf(shape);
  if (figure || rawKind === "actor" || rawKind === "prop") {
    if (!figure) return null;
    const { w, h, custom } = figure;
    const [sx, sy] = [num(shape.x), num(shape.y)];
    const feet = figure.feet && !shape.corner;
    const [x, y] = sx === null || sy === null ? freeSlot(frames, w, h) : feet ? [sx - w / 2, sy - h] : [sx, sy];
    const own = str(shape.id) ?? `#${index}`;
    const frame = { id: own, x, y, w, h };
    frames.push(frame);
    byId.set(own, frame);
    return { type: "image", id: `${LIVE_PREFIX}${own}`, x, y, width: w, height: h, customData: custom };
  }
  if (rawKind === "image" || rawKind === "math" || rawKind === "html") {
    const w = num(shape.width) ?? (rawKind === "math" ? 200 : rawKind === "html" ? 720 : 160);
    const h = num(shape.height) ?? (rawKind === "math" ? 56 : rawKind === "html" ? 480 : 120);
    const sx = num(shape.x);
    const sy = num(shape.y);
    const [x, y] = sx !== null && sy !== null ? [sx, sy] : freeSlot(frames, w, h);
    const own = str(shape.id) ?? `#${index}`;
    const s: Record<string, any> = {
      type: "rectangle", id: `${LIVE_PREFIX}${own}`, x, y, width: w, height: h,
      strokeColor: "#868e96", backgroundColor: "#f8f9fa", fillStyle: "solid", strokeStyle: "dashed", roundness: { type: 3 },
      label: {
        text:
          rawKind === "math"
            ? `∑ ${String(shape.tex ?? "").slice(0, 40)}`
            : rawKind === "html"
              ? `正在写卡片「${String(shape.title ?? "").slice(0, 30) || "…"}」${typeof shape.html === "string" ? `（${Math.round(shape.html.length / 1024)} KB）` : ""}`
              : "[图片]",
        fontSize: rawKind === "html" ? 18 : 14,
      },
    };
    const frame = { id: own, x, y, w, h };
    frames.push(frame);
    byId.set(own, frame);
    return s;
  }
  const kind = stampId && (!rawKind || rawKind === "stamp") ? "stamp" : rawKind;
  if (!kind || !SHAPES.includes(kind)) return null;
  const isStamp = kind === "stamp";
  const linear = kind === "arrow" || kind === "line";
  // 端点还没写到（流程图常先写 edges 再写 nodes）：先不画，不然会在空地上摆一排悬空的箭头。
  // 服务器也拒端点不存在的箭头，写完了还认不出的本来就画不出来。
  if (linear) {
    for (const end of [shape.from, shape.to]) {
      const target = str(end);
      if (target && !byId.has(target)) return null;
    }
  }
  const [stampW, stampH] = isStamp ? resolveStampBox(stampId, num(shape.width), num(shape.height)) : [0, 0];
  const w = kind === "text" ? 120 : isStamp ? stampW : (num(shape.width) ?? (linear ? 160 : DEFAULT_W));
  const h = kind === "text" ? 30 : isStamp ? stampH : (num(shape.height) ?? (linear ? 0 : DEFAULT_H));
  const b = bounds(frames);
  const sx = num(shape.x);
  const sy = num(shape.y);
  const [x, y] =
    sx !== null && sy !== null
      ? [sx, sy]
      : sx !== null
        ? [sx, b ? b.top : 100]
        : sy !== null
          ? [b ? b.right + GAP * 2 : 100, sy]
          : freeSlot(frames, w, h);
  const own = str(shape.id) ?? `#${index}`;
  const s: Record<string, any> = { type: isStamp ? "rectangle" : kind, id: `${LIVE_PREFIX}${own}`, x, y };
  if (kind !== "text") Object.assign(s, { width: w, height: h });
  if (isStamp) {
    s.strokeColor = "#868e96";
    s.backgroundColor = "#f1f3f5";
    s.fillStyle = "solid";
    s.strokeStyle = "dashed";
    s.roundness = { type: 3 };
  } else {
    style(s, shape);
  }
  const text = typeof shape.text === "string" ? shape.text : null;
  if (isStamp) {
    const tag = stampId ?? "stamp";
    s.label = { text: text && text.trim() ? `${text.trim()}\n[${tag}]` : `[${tag}]`, fontSize: 13 };
  } else if (text !== null) {
    if (kind === "text") s.text = text;
    else if (text) s.label = { text };
  }
  if (kind === "text" && num(shape.fontSize) !== null) s.fontSize = num(shape.fontSize);
  if (linear) {
    if (Array.isArray(shape.points)) s.points = shape.points;
    else if (sx === null && sy === null) {
      const from = byId.get(str(shape.from) ?? "");
      const to = byId.get(str(shape.to) ?? "");
      const line = from && to ? connect(from, to) : null;
      if (line) Object.assign(s, line);
    }
  }
  const frame = { id: own, x: s.x, y: s.y, w: Math.abs(s.width ?? w), h: Math.abs(s.height ?? h) };
  frames.push(frame);
  byId.set(own, frame);
  return s;
}

/** 服务器 `graph_positions`：节点的左上角。 */
export function graphPositions(
  nodes: { id: string; w: number; h: number }[],
  edges: { from: string; to: string }[],
  cfg: { kind: string; columns: number; gapX: number; gapY: number; originX: number; originY: number },
): [number, number][] {
  const n = nodes.length;
  const pos: [number, number][] = nodes.map(() => [cfg.originX, cfg.originY]);
  if (n === 0) return pos;
  const packRow = (indices: number[], y0: number) => {
    const rowH = Math.max(0, ...indices.map((i) => nodes[i].h));
    let x = cfg.originX;
    indices.forEach((i, slot) => {
      pos[i] = [x, y0 + (rowH - nodes[i].h) / 2];
      x += nodes[i].w;
      if (slot + 1 !== indices.length) x += cfg.gapX;
    });
  };
  if (cfg.kind === "row") {
    packRow(nodes.map((_, i) => i), cfg.originY);
  } else if (cfg.kind === "column") {
    const colW = Math.max(0, ...nodes.map((s) => s.w));
    let y = cfg.originY;
    nodes.forEach((s, i) => {
      pos[i] = [cfg.originX + (colW - s.w) / 2, y];
      y += s.h;
      if (i + 1 !== n) y += cfg.gapY;
    });
  } else if (cfg.kind === "grid") {
    const cols = Math.max(1, cfg.columns);
    const rows = Math.ceil(n / cols);
    const colW = new Array<number>(cols).fill(0);
    const rowH = new Array<number>(rows).fill(0);
    nodes.forEach((s, i) => {
      colW[i % cols] = Math.max(colW[i % cols], s.w);
      rowH[Math.floor(i / cols)] = Math.max(rowH[Math.floor(i / cols)], s.h);
    });
    const sum = (a: number[], k: number) => a.slice(0, k).reduce((p, q) => p + q, 0);
    nodes.forEach((s, i) => {
      const c = i % cols;
      const r = Math.floor(i / cols);
      pos[i] = [cfg.originX + sum(colW, c) + cfg.gapX * c + (colW[c] - s.w) / 2, cfg.originY + sum(rowH, r) + cfg.gapY * r + (rowH[r] - s.h) / 2];
    });
  } else {
    const idx = new Map(nodes.map((s, i) => [s.id, i]));
    const adj: number[][] = nodes.map(() => []);
    for (const e of edges) {
      const a = idx.get(e.from);
      const b = idx.get(e.to);
      if (a !== undefined && b !== undefined && a !== b) adj[a].push(b);
    }
    // 灰节点上的边是回边，不进分层；树边 / 前向边 / 交叉边留下，再取最长路。
    const color = new Array<number>(n).fill(0);
    const forward: [number, number][] = [];
    const walk = (u: number) => {
      color[u] = 1;
      for (const v of adj[u]) {
        if (color[v] === 1) continue;
        forward.push([u, v]);
        if (color[v] === 0) walk(v);
      }
      color[u] = 2;
    };
    for (let i = 0; i < n; i++) if (color[i] === 0) walk(i);
    const indeg = new Array<number>(n).fill(0);
    const out: number[][] = nodes.map(() => []);
    for (const [u, v] of forward) {
      out[u].push(v);
      indeg[v] += 1;
    }
    const level = new Array<number>(n).fill(0);
    const queued = new Array<boolean>(n).fill(false);
    const queue: number[] = [];
    for (let i = 0; i < n; i++)
      if (indeg[i] === 0) {
        queue.push(i);
        queued[i] = true;
      }
    while (queue.length) {
      const u = queue.shift()!;
      for (const v of out[u]) {
        level[v] = Math.max(level[v], level[u] + 1);
        indeg[v] = Math.max(0, indeg[v] - 1);
        if (indeg[v] === 0 && !queued[v]) {
          queued[v] = true;
          queue.push(v);
        }
      }
    }
    if (queued.includes(false)) {
      const extra = Math.max(...level) + 1;
      for (let i = 0; i < n; i++) if (!queued[i]) level[i] = extra;
    }
    const perLevel: number[][] = Array.from({ length: Math.max(...level) + 1 }, () => []);
    level.forEach((l, i) => perLevel[l].push(i));
    if (cfg.kind === "layered_lr") {
      let x = cfg.originX;
      for (const col of perLevel) {
        if (col.length === 0) continue;
        const colW = Math.max(0, ...col.map((i) => nodes[i].w));
        let y = cfg.originY;
        for (const i of col) {
          pos[i] = [x + (colW - nodes[i].w) / 2, y];
          y += nodes[i].h + cfg.gapY;
        }
        x += colW + cfg.gapX;
      }
    } else {
      let y = cfg.originY;
      for (const row of perLevel) {
        if (row.length === 0) continue;
        packRow(row, y);
        y += Math.max(0, ...row.map((i) => nodes[i].h)) + cfg.gapY;
      }
    }
  }
  return pos;
}

const center = (f: Frame) => ({ x: f.x + f.w / 2, y: f.y + f.h / 2 });

function applyGraphArgs(
  args: Record<string, unknown>,
  stepFinal: boolean,
  frames: Frame[],
  byId: Map<string, Frame>,
  plan: LivePlan,
): { nodeCount: number; edgeCount: number } {
  const settled = <T>(items: T[]) => (stepFinal ? items : items.slice(0, -1));
  const rawNodes = settled(list(args.nodes).map(obj)).filter((n) => str(n.id));
  const rawEdges = settled(list(args.edges).map(obj)).filter((e) => str(e.from) && str(e.to));
  const nodes = rawNodes.map((n) => {
    const stampId = str(n.stamp);
    const figure = figureOf(n);
    const kind = figure ? (figure.custom.dockActor ? "actor" : "prop") : stampId && (!str(n.type) || str(n.type) === "stamp") ? "stamp" : NODE_SHAPES.includes(str(n.type) ?? "") ? str(n.type)! : "rectangle";
    const [sw, sh] = figure ? [figure.w, figure.h] : kind === "stamp" ? resolveStampBox(stampId, num(n.width), num(n.height)) : [Math.max(1, num(n.width) ?? GRAPH_W), Math.max(1, num(n.height) ?? GRAPH_H)];
    return {
      id: str(n.id)!,
      kind,
      stamp: stampId,
      text: typeof n.text === "string" ? n.text : "",
      w: Math.max(1, sw),
      h: Math.max(1, sh),
    };
  });
  const hasEdgeLabels = rawEdges.some((e) => typeof e.text === "string" && e.text.trim().length > 0);
  const b = bounds(frames);
  const layout = ["row", "column", "grid", "layered", "layered_lr"].includes(str(args.layout) ?? "") ? str(args.layout)! : "layered";
  const columns = num(args.columns);
  const positions = graphPositions(
    nodes,
    rawEdges.map((e) => ({ from: str(e.from)!, to: str(e.to)! })),
    {
      kind: layout,
      columns: columns !== null && columns >= 1 ? Math.floor(columns) : layout === "grid" ? 3 : 1,
      gapX: num(args.gap_x) ?? (hasEdgeLabels ? (layout === "layered_lr" ? 128 : 88) : GRAPH_GAP_X),
      gapY: num(args.gap_y) ?? (hasEdgeLabels ? 108 : GRAPH_GAP_Y),
      originX: b ? b.right + GAP * 2 : 100,
      originY: b ? b.top : 100,
    },
  );
  nodes.forEach((n, i) => {
    const [x, y] = positions[i];
    const rawNode = rawNodes[i] ?? {};
    const extra: Record<string, any> = {};
    for (const k of ["role", "kind", "pose", "mood", "hold", "color", "stroke", "fill", "strokeStyle", "strokeWidth", "opacity", "roundness", "fontSize", "stamp"]) {
      if (rawNode[k] !== undefined) extra[k] = rawNode[k];
    }
    const s = addShape({ type: n.kind, id: n.id, x, y, width: n.w, height: n.h, corner: true, ...(n.text ? { text: n.text } : {}), ...extra }, i, frames, byId);
    if (s) plan.skeletons.push(s);
  });
  rawEdges.forEach((e, i) => {
    const extra: Record<string, any> = {};
    for (const k of ["color", "stroke", "strokeStyle", "strokeWidth", "opacity", "startArrowhead", "endArrowhead"]) {
      if (e[k] !== undefined) extra[k] = e[k];
    }
    const s = addShape({ type: "arrow", from: e.from, to: e.to, id: str(e.id) ?? `e-${str(e.from)}-${str(e.to)}#${i}`, ...(typeof e.text === "string" ? { text: e.text } : {}), ...extra }, i, frames, byId);
    if (s) plan.skeletons.push(s);
  });
  const last = plan.skeletons.filter((s) => s.type !== "arrow").at(-1);
  if (last) plan.pointer = { x: last.x + (last.width ?? 0) / 2, y: last.y + (last.height ?? 0) / 2 };
  return { nodeCount: nodes.length, edgeCount: rawEdges.length };
}

function applyEditArgs(
  args: Record<string, unknown>,
  stepFinal: boolean,
  frames: Frame[],
  byId: Map<string, Frame>,
  plan: LivePlan,
): { clear: boolean; deletes: string[]; updates: string[]; added: number } {
  const settled = <T>(items: T[]) => (stepFinal ? items : items.slice(0, -1));
  const point = (ids: string[]) => {
    const hit = ids.map((id) => byId.get(id)).filter((f): f is Frame => !!f);
    if (hit.length) plan.pointer = center(hit[hit.length - 1]);
  };
  if (args.clear === true) {
    const b = bounds(frames);
    if (b) plan.pointer = { x: (b.left + b.right) / 2, y: (b.top + b.bottom) / 2 };
    frames.length = 0;
    byId.clear();
    plan.skeletons.length = 0;
  }
  const deletes = settled(list(args.delete))
    .map(str)
    .filter((id): id is string => !!id && byId.has(id));
  const updates = settled(list(args.update).map(obj))
    .map((u) => str(u.id))
    .filter((id): id is string => !!id);
  for (const id of [...deletes, ...updates]) {
    if (byId.has(id) && !plan.targets.includes(id)) plan.targets.push(id);
  }
  point(plan.targets);
  let added = 0;
  settled(list(args.add).map(obj)).forEach((a, i) => {
    const s = addShape(a, plan.skeletons.length + i, frames, byId);
    if (!s) return;
    plan.skeletons.push(s);
    added += 1;
    plan.pointer = { x: s.x + (s.width ?? 0) / 2, y: s.y + (s.height ?? 0) / 2 };
  });
  return { clear: args.clear === true, deletes, updates, added };
}

/** 分步讲解写到哪了：哪几步已经写完（可以先演），正在写第几步、话说到哪。 */
export function stepsWritten(args: Record<string, unknown>, final: boolean): { done: Record<string, any>[]; step: number; say: string } {
  const steps = list(args.steps).map(obj);
  const now = steps[steps.length - 1];
  return { done: final ? steps : steps.slice(0, -1), step: steps.length, say: str(now?.say) ?? "" };
}

/**
 * 一次调用（补全过的参数）的预览。`final` = 参数已经写完（tool-input）：数组最后一项也画。
 * `scene` 是画布上现有的元素（草稿会被跳过）。
 */
export function livePlan(args: Record<string, unknown>, final: boolean, scene: readonly El[]): LivePlan {
  const existing = scene.filter((e) => !e.isDeleted && !isLive(e));
  const frames: Frame[] = existing.filter((e) => !e.containerId).map(frameOf);
  const byId = new Map(frames.map((f) => [f.id, f]));
  const settled = <T>(items: T[]) => (final ? items : items.slice(0, -1));
  const plan: LivePlan = { skeletons: [], targets: [], pointer: null, status: "Agent 正在改画布…" };
  const point = (ids: string[]) => {
    const hit = ids.map((id) => byId.get(id)).filter((f): f is Frame => !!f);
    if (hit.length) plan.pointer = center(hit[hit.length - 1]);
  };

  // canvas_graph：节点照服务器排好，边从节点的边连到边。
  if (Array.isArray(args.nodes) || (args.nodes && typeof args.nodes === "object")) {
    const { nodeCount, edgeCount } = applyGraphArgs(args, final, frames, byId, plan);
    plan.status = `Agent 正在画流程图：${nodeCount} 个节点、${edgeCount} 条边`;
    return plan;
  }

  // canvas_edit：先删、再改、再加（服务器的顺序）。
  const isEdit = ["add", "update", "delete", "clear", "ops"].some((k) => k in args);
  if (isEdit) {
    const { clear, deletes, updates, added } = applyEditArgs(args, final, frames, byId, plan);
    // 排版操作（ops）：指着要动的那几个。
    const opIds = settled(list(args.ops).map(obj))
      .flatMap((o) => [...list(o.ids).map(str), str(o.id), str(o.ref)])
      .filter((id): id is string => !!id && byId.has(id));
    if (opIds.length) {
      plan.targets = [...new Set([...plan.targets, ...opIds])];
      if (!plan.pointer) point(opIds);
    }
    const parts = [
      clear ? "清空" : "",
      deletes.length ? `删 ${deletes.length} 个` : "",
      updates.length ? `改 ${updates.length} 个` : "",
      added ? `画 ${added} 个` : "",
      opIds.length ? `排 ${opIds.length} 个` : "",
    ].filter(Boolean);
    if (parts.length) plan.status = `Agent 正在${parts.join("、")}图形…`;
    return plan;
  }

  // canvas_html：新卡片先画个占位框（标题 + 写了多少），改已有的卡片就指着它。
  if (typeof args.html === "string" || typeof args.old_string === "string") {
    const id = str(args.id);
    if (id && byId.has(id)) {
      plan.targets = [id];
      point([id]);
      plan.status = "Agent 正在改卡片…";
      return plan;
    }
    const s = addShape({ ...args, type: "html" }, 0, frames, byId);
    if (s) {
      plan.skeletons.push(s);
      plan.focus = [String(s.id)];
      plan.pointer = { x: s.x + s.width / 2, y: s.y + s.height / 2 };
    }
    plan.status = "Agent 正在写卡片…";
    return plan;
  }

  // 排版类（group / align / style / layer / fit_text / distribute / layout / place / duplicate）：
  // 指着要动的那几个。
  const ids = [...settled(list(args.ids)).map(str), str(args.id), str(args.ref)].filter((id): id is string => !!id && byId.has(id));
  plan.targets = [...new Set(ids)];
  point(plan.targets);
  if (plan.targets.length) plan.status = `Agent 正在调整 ${plan.targets.length} 个图形…`;
  return plan;
}
