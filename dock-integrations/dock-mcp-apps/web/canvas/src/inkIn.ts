// Agent 直接改了板（不是讲解）：新画的东西由主持一笔一笔描上去，不是啪地冒出来。
// 编辑器里已经是终态，这里只是把「多出来的、变了的」排成一段几秒钟的演出，盖在上面放一遍。

import { backdropOf, type Beat, type El, type TraceStep } from "./timeline.ts";

/** 整段最多这么久（秒）：东西多就画得快。 */
export const INK_SECONDS = 5;
/** 一次多出这么多就不演了（整板导入、翻页）。 */
const TOO_MANY = 90;

const topOf = (e: El): string => (typeof e.customData?.dockStampPart === "string" ? e.customData.dockStampPart : (e.containerId ?? e.id));

/** `before` → `after` 排成一次施工；没什么可画的回 null。 */
export function inkRun(before: readonly El[], after: readonly El[]): TraceStep[] | null {
  const old = new Map(before.filter((e) => !e.isDeleted).map((e) => [e.id, e]));
  const now = after.filter((e) => !e.isDeleted);
  const added = now.filter((e) => !old.has(e.id));
  // 网页卡片舞台画不了；布景先铺。
  const parts = new Map<string, El[]>();
  for (const e of added) {
    if (e.type === "embeddable" || e.type === "iframe") continue;
    parts.set(topOf(e), [...(parts.get(topOf(e)) ?? []), e]);
  }
  if (!parts.size || parts.size > TOO_MANY) return null;
  // 先画东西，再连线：箭头要有两头才看得懂。
  const rank = (els: El[]) => (els.some((e) => backdropOf(e)) ? 0 : els[0].type === "arrow" || els[0].type === "line" ? 2 : 1);
  const groups = [...parts.values()].sort((a, b) => rank(a) - rank(b));
  const beats: Beat[] = groups.map((set) => ({ op: "edit", set }));
  const held = new Set(added.map((e) => e.id));
  return [{ v: 2, runId: "ink", targetRev: 0, step: 1, total: 1, say: null, beats, base: { elements: now.filter((e) => !held.has(e.id)), pending: [] }, order: now.map((e) => e.id) }];
}
