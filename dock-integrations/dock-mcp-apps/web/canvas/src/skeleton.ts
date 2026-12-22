// 骨架交给 Excalidraw 的 convertToExcalidrawElements 之前：箭头哪一端要拿掉、事后自己绑。
//
// convertToExcalidrawElements 只会把箭头绑到同一批里的 rectangle / ellipse / diamond / text；
// 端点是别的类型（图片、公式、函数图像、图章部件……）时它先报 "Unhandled element start type"，
// 接着照样调 bindLinearElement(箭头, undefined) —— 读 undefined.id 直接抛错，整批骨架画不出来。
// 端点不在这一批里的（已经画好的图形），它也绑不上。这两种都从骨架里拿掉那一端，画完再自己补绑定。

/* eslint-disable @typescript-eslint/no-explicit-any */

/** convertToExcalidrawElements 认得、能直接绑箭头的类型。 */
const CONVERTIBLE = new Set(["rectangle", "ellipse", "diamond", "text"]);

export interface ManualBinding {
  arrow: string;
  end: "start" | "end";
  target: string;
}

/**
 * `pending`：这一批骨架；`existing`：画布上已有的（没删的）元素 id → 类型。
 * 回拿掉了要手动绑的端点之后的骨架副本，和要手动补的绑定（目标不存在的端点直接丢掉）。
 */
export function splitArrowEnds(
  pending: readonly Record<string, any>[],
  existing: ReadonlyMap<string, string>,
): { skeletons: Record<string, any>[]; manual: ManualBinding[] } {
  const batchType = new Map<string, string>();
  for (const p of pending) if (typeof p.id === "string") batchType.set(p.id, String(p.type ?? ""));
  const manual: ManualBinding[] = [];
  const skeletons = pending.map((p) => {
    const copy = { ...p };
    for (const end of ["start", "end"] as const) {
      const target = p[end]?.id;
      if (typeof target !== "string") continue;
      const inBatch = batchType.get(target);
      if (inBatch !== undefined && CONVERTIBLE.has(inBatch)) continue;
      delete copy[end];
      if (inBatch !== undefined || existing.has(target)) manual.push({ arrow: String(p.id), end, target });
    }
    return copy;
  });
  return { skeletons, manual };
}

/**
 * 要存回服务器的元素：版本变过的，加上这次刚从骨架（`drawn`）画出来的，连同框里的字。
 * 刚画的不看版本：同一个 id 以前存过、又被收走重画，版本可能正好一样；不交回去，
 * 服务器那边骨架算画好了、图形却没有，两头都丢。
 */
export function unsaved<E extends { id: string; version: number; containerId?: string | null }>(
  all: readonly E[],
  synced: ReadonlyMap<string, number>,
  drawn: readonly string[],
): E[] {
  const fresh = new Set(drawn);
  return all.filter((e) => fresh.has(e.id) || (!!e.containerId && fresh.has(e.containerId)) || synced.get(e.id) !== e.version);
}
