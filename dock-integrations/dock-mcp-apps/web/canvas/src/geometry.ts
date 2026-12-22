// 界面工具用到的纯函数（不碰 Excalidraw，Node 自带 test 直接跑：npm test）。

/* eslint-disable @typescript-eslint/no-explicit-any */
export type El = Record<string, any> & { id: string; type: string; isDeleted?: boolean };

export interface Brief {
  id: string;
  type: string;
  label: string;
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface Area {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 图形的标签：文字自己的内容，或框里那段文字。 */
export function labelOf(e: El, all: readonly El[]): string {
  if (e.type === "text") return e.text ?? "";
  return all.find((x) => !x.isDeleted && x.containerId === e.id)?.text ?? "";
}

export function brief(e: El, all: readonly El[]): Brief {
  const r = Math.round;
  return {
    id: e.id,
    type: e.type,
    label: labelOf(e, all).slice(0, 80),
    x: r(Math.min(e.x, e.x + e.width)),
    y: r(Math.min(e.y, e.y + e.height)),
    width: r(Math.abs(e.width)),
    height: r(Math.abs(e.height)),
  };
}

export function line(b: Brief): string {
  return `${b.type} ${b.id}${b.label ? `「${b.label}」` : ""} (${b.x},${b.y}) ${b.width}×${b.height}`;
}

/** 顶层图形（不含容器里的标签文字、已删除的）。 */
export const shapes = (all: readonly El[]) => all.filter((e) => !e.isDeleted && !e.containerId);

/** 参数里的 `ids`：只留非空字符串。 */
export function idsOf(args: Record<string, unknown> | undefined): string[] {
  const out: string[] = [];
  const walk = (v: unknown): void => {
    if (typeof v === "string") {
      if (v.length > 0) out.push(v);
      return;
    }
    if (Array.isArray(v)) {
      v.forEach(walk);
      return;
    }
    if (v && typeof v === "object") {
      const item = (v as Record<string, unknown>).item;
      if (item !== undefined) walk(item);
    }
  };
  walk(args?.ids);
  return out;
}

/** 参数里的开关：模型端可能写成 "true"。 */
export function flagOf(args: Record<string, unknown> | undefined, key: string): boolean {
  const v = args?.[key];
  return v === true || v === "true" || v === 1;
}

/** Excalidraw 的 appState → 用户看着的画布区域（画布坐标）。 */
export function viewportOf(s: { scrollX: number; scrollY: number; width: number; height: number; zoom?: { value: number } }): Area & { zoom: number } {
  const zoom = s.zoom?.value ?? 1;
  return { x: -s.scrollX, y: -s.scrollY, width: s.width / zoom, height: s.height / zoom, zoom };
}

/**
 * 包围盒整个落在区域里，四边各让出 `pad`（屏幕像素，按 `view.zoom` 换成画布坐标）。
 * 画布上下盖着工具条：只露一半的不算看得见。
 */
export function within(e: El, view: Area & { zoom: number }, pad: { top: number; right: number; bottom: number; left: number }): boolean {
  const z = view.zoom || 1;
  const x1 = Math.min(e.x, e.x + e.width);
  const y1 = Math.min(e.y, e.y + e.height);
  const x2 = Math.max(e.x, e.x + e.width);
  const y2 = Math.max(e.y, e.y + e.height);
  return x1 >= view.x + pad.left / z && y1 >= view.y + pad.top / z && x2 <= view.x + view.width - pad.right / z && y2 <= view.y + view.height - pad.bottom / z;
}

/** 包围盒和区域相交（大致：旋转、多点线按未旋转的包围盒算）。 */
export function intersects(e: El, view: Area): boolean {
  const x1 = Math.min(e.x, e.x + e.width);
  const y1 = Math.min(e.y, e.y + e.height);
  const x2 = Math.max(e.x, e.x + e.width);
  const y2 = Math.max(e.y, e.y + e.height);
  return x2 >= view.x && x1 <= view.x + view.width && y2 >= view.y && y1 <= view.y + view.height;
}

/** 截图要带上的元素：选中的图形、框里的文字，和两端都在选中图形上的箭头 / 线。不给 ids 截全部。 */
export function snapshotElements(all: readonly El[], ids: readonly string[]): El[] {
  const live = all.filter((e) => !e.isDeleted);
  if (ids.length === 0) return live;
  const want = new Set(ids);
  const picked = new Set(
    live
      .filter(
        (e) =>
          (want.has(e.id) && !e.containerId) ||
          (e.startBinding?.elementId && e.endBinding?.elementId && want.has(e.startBinding.elementId) && want.has(e.endBinding.elementId)),
      )
      .map((e) => e.id),
  );
  // 框里的文字、箭头上的字跟着容器走。
  return live.filter((e) => picked.has(e.id) || (e.containerId && picked.has(e.containerId)));
}

/**
 * 按服务端的元素顺序排（z 序 = 数组顺序）：服务端说了算，
 * 不在远端里的接在后面，保持相对顺序。
 */
export function sortByRemoteOrder<T extends { id: string }>(merged: readonly T[], remoteIds: readonly string[]): T[] {
  const rank = new Map<string, number>();
  remoteIds.forEach((id, i) => rank.set(id, i));
  return [...merged].sort((a, b) => (rank.get(a.id) ?? Number.MAX_SAFE_INTEGER) - (rank.get(b.id) ?? Number.MAX_SAFE_INTEGER));
}

/** 场景名字占的高度（写在框外，见 stage.ts）。 */
const SCENE_TITLE = 64;

/** 整页正好放满时的镜头：四周留出工具条的地方（`pad`），小图不放大；内容太长也不小于 10%（编辑器的下限）。 */
export function wholeView(els: readonly El[], view: { width: number; height: number }, pad: { top: number; right: number; bottom: number; left: number }): { cx: number; cy: number; zoom: number } | null {
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const e of els) {
    if (e.isDeleted) continue;
    x0 = Math.min(x0, e.x, e.x + e.width);
    // 场景的名字写在框的上沿外面。
    const above = e.customData?.dockScene?.title ? SCENE_TITLE : 0;
    y0 = Math.min(y0, e.y - above, e.y + e.height);
    x1 = Math.max(x1, e.x, e.x + e.width);
    y1 = Math.max(y1, e.y, e.y + e.height);
  }
  if (x1 < x0) return null;
  const [w, h] = [Math.max(80, view.width - pad.left - pad.right), Math.max(80, view.height - pad.top - pad.bottom)];
  const zoom = Math.max(0.1, Math.min(1, w / Math.max(1, x1 - x0), h / Math.max(1, y1 - y0)));
  return { cx: (x0 + x1) / 2 - (pad.left - pad.right) / 2 / zoom, cy: (y0 + y1) / 2 - (pad.top - pad.bottom) / 2 / zoom, zoom };
}
