// 骨架 → 完整元素：Agent 加的图形先是骨架，在界面里用 Excalidraw 画成完整元素（算箭头路径、排标签）。
// 平时看板、施工回放、出片都走这里。

import { convertToExcalidrawElements, restoreElements } from "@excalidraw/excalidraw";
import { hash } from "dock-core/sketch";
import { actorSvg, backdropSvg, propSvg, svgUrl } from "./actors.ts";
import { mathFileId, typeset } from "./math.ts";
import { splitArrowEnds } from "./skeleton.ts";
import type { ActorSpec, PropSpec } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
type El = Record<string, any> & { id: string; type: string; version: number; isDeleted?: boolean };

/** 人物 / 物件静止的那张图。同一个样子同一个 fileId，重复画不会多出文件。 */
export function figureFile(id: string, custom: { dockActor?: ActorSpec; dockProp?: PropSpec; dockBackdrop?: string }): Record<string, any> {
  if (custom.dockBackdrop) return { id: `dock-bg-${custom.dockBackdrop}`, mimeType: "image/svg+xml", dataURL: svgUrl(backdropSvg(custom.dockBackdrop)), created: 1 };
  const spec = custom.dockActor ?? custom.dockProp;
  const svg = custom.dockActor ? actorSvg(id, custom.dockActor) : propSvg(id, custom.dockProp!);
  const key = JSON.stringify(spec);
  return { id: `dock-fig-${hash(id + key)}-${hash(key + "·" + key.length)}`, mimeType: "image/svg+xml", dataURL: svgUrl(svg), created: 1 };
}

function hashSeed(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0) || 1;
}

/**
 * 骨架 → 完整元素。箭头连到已有的完整元素时，那一端先从骨架里拿掉（Excalidraw 会把引用的
 * 图形另画一份），画完再自己补绑定；箭头的位置服务器已经按两端算好了。
 * 带 `customData.dockStampPart` 的图章子元素、手画线（圈、下划线）已是完整 Excalidraw 元素（含 `freedraw`），直接走 `restoreElements`。
 */
export function materialize(pending: Record<string, any>[], existing: readonly El[]): { made: El[]; touched: El[]; files: Record<string, any>[] } {
  if (pending.length === 0) return { made: [], touched: [], files: [] };
  const files: Record<string, any>[] = [];
  const pendingIds = new Set(pending.map((p) => p.id));
  const byId = new Map(existing.filter((e) => !e.isDeleted).map((e) => [e.id, e]));
  const rawParts: Record<string, any>[] = [];
  const skeletons: Record<string, any>[] = [];
  for (const p of pending) {
    // 图章子元素、HTML 卡片（embeddable）：服务器给的就是整元素，补齐默认字段即可（convert 不认 embeddable）。
    if (typeof p.customData?.dockStampPart === "string" || p.type === "embeddable" || p.type === "freedraw") {
      const min = typeof p.customData?.dockMinVersion === "number" ? p.customData.dockMinVersion : 1;
      const { dockMinVersion: _, ...restCustom } = p.customData ?? {};
      rawParts.push({
        ...p,
        seed: typeof p.seed === "number" ? p.seed : hashSeed(String(p.id ?? "part")),
        version: Math.max(typeof p.version === "number" ? p.version : 1, min),
        versionNonce: typeof p.versionNonce === "number" ? p.versionNonce : hashSeed(`vn:${String(p.id ?? "part")}`),
        updated: typeof p.updated === "number" ? p.updated : Date.now(),
        isDeleted: false,
        customData: Object.keys(restCustom).length ? restCustom : undefined,
      });
      continue;
    }
    let copy: Record<string, any> = { ...p };
    // 人物、物件：编辑器里是一张静止的 SVG 图片（活的那份由舞台画）。
    if (p.customData?.dockActor || p.customData?.dockProp || p.customData?.dockBackdrop) {
      const f = figureFile(String(p.id), p.customData);
      files.push(f);
      copy = { ...copy, fileId: f.id, status: "saved", scale: [1, 1] };
    }
    // 公式：MathJax 排成 SVG 图片（同步）；排不了就用红字把 TeX 原样摆出来，并带上错误。
    const math = p.customData?.dockMath;
    if (math && typeof math.tex === "string" && !p.fileId) {
      const fontSize = typeof math.fontSize === "number" ? math.fontSize : 28;
      const color = typeof math.color === "string" ? math.color : "#1e1e1e";
      try {
        const t = typeset(math.tex, fontSize, color);
        const fileId = mathFileId(math.tex, fontSize, color);
        files.push({ id: fileId, mimeType: "image/svg+xml", dataURL: t.dataURL, created: Date.now() });
        const align = typeof math.align === "string" ? math.align : "left";
        const ax = typeof math.anchorX === "number" ? math.anchorX : null;
        const x = ax === null || align === "left" ? p.x : align === "center" ? ax - t.width / 2 : ax - t.width;
        copy = { ...copy, fileId, x, width: t.width, height: t.height, status: "saved", scale: [1, 1] };
      } catch (e) {
        const { dockMath: _, ...rest } = p.customData ?? {};
        copy = {
          type: "text", id: p.id, x: p.x, y: p.y, text: math.tex, fontSize: Math.min(24, fontSize), strokeColor: "#e03131",
          customData: { ...rest, dockMathError: String((e as Error)?.message ?? e) },
        };
      }
    }
    skeletons.push(copy);
  }
  // 箭头端点：Excalidraw 绑不上的（图片等、或已在画布上的）拿掉，画完自己补。
  const split = splitArrowEnds(skeletons, new Map([...byId.values()].map((e) => [e.id, e.type])));
  skeletons.splice(0, skeletons.length, ...split.skeletons);
  const outside = split.manual;
  const converted = skeletons.length
    ? (convertToExcalidrawElements(skeletons as never, { regenerateIds: false }) as unknown as El[])
    : [];
  const restoredParts = rawParts.length
    ? (restoreElements(rawParts as never, null, { refreshDimensions: true, repairBindings: true }) as unknown as El[])
    : [];
  // 重用了删掉的 id：版本要压过墓碑，不然合并时墓碑赢（服务器在 customData 里记了下限）。
  // 框里的标签是 convert 另生的文字元素，不带 customData：用它那个框的下限（服务器已把标签墓碑算进去）。
  const mins = new Map<string, number>();
  for (const e of converted) if (typeof e.customData?.dockMinVersion === "number") mins.set(e.id, e.customData.dockMinVersion);
  const cleanConverted = converted.map((e) => {
    // textAlign center / right 的文字：量出真宽度后照服务器给的锚点重摆。
    const anchor = e.customData?.dockAnchor;
    if (anchor && typeof anchor.x === "number" && e.type === "text") {
      const w = Math.abs(e.width ?? 0);
      e.x = anchor.align === "right" ? anchor.x - w : anchor.x - w / 2;
      const { dockAnchor: _a, ...rest } = e.customData ?? {};
      e.customData = Object.keys(rest).length ? rest : undefined;
    }
    const min = e.customData?.dockMinVersion ?? (e.containerId ? mins.get(e.containerId) : undefined);
    if (typeof min !== "number") return e;
    const { dockMinVersion: _, ...rest } = e.customData ?? {};
    return { ...e, version: Math.max(e.version, min), customData: Object.keys(rest).length ? rest : undefined };
  });
  // 标签文字的 id 定死成「<容器>-label」：两个界面各画一遍也合并成同一个元素，不会多出一份标签。
  const rename = new Map<string, string>();
  for (const e of cleanConverted) if (e.type === "text" && e.containerId && pendingIds.has(e.containerId)) rename.set(e.id, `${e.containerId}-label`);
  for (const e of cleanConverted) {
    if (rename.has(e.id)) e.id = rename.get(e.id)!;
    if (Array.isArray(e.boundElements)) e.boundElements = e.boundElements.map((b: any) => (rename.has(b.id) ? { ...b, id: rename.get(b.id) } : b));
  }
  const convById = new Map(cleanConverted.map((e) => [e.id, e]));
  const boundTextByContainer = new Map<string, El[]>();
  for (const e of cleanConverted) {
    if (e.type === "text" && e.containerId) {
      const arr = boundTextByContainer.get(e.containerId) ?? [];
      arr.push(e);
      boundTextByContainer.set(e.containerId, arr);
    }
  }
  const partById = new Map(restoredParts.map((e) => [e.id, e]));
  const made: El[] = [];
  const emitted = new Set<string>();
  for (const p of pending) {
    const part = partById.get(p.id);
    if (part && !emitted.has(part.id)) {
      emitted.add(part.id);
      made.push(part);
      continue;
    }
    const c = convById.get(p.id);
    if (c && !emitted.has(c.id)) {
      emitted.add(c.id);
      made.push(c);
      for (const t of boundTextByContainer.get(c.id) ?? []) {
        if (!emitted.has(t.id)) {
          emitted.add(t.id);
          made.push(t);
        }
      }
    }
  }
  for (const e of cleanConverted) {
    if (!emitted.has(e.id)) {
      emitted.add(e.id);
      made.push(e);
    }
  }
  const madeById = new Map(made.map((e) => [e.id, e]));
  const touchedById = new Map<string, El>();
  for (const { arrow, end, target } of outside) {
    const a = madeById.get(arrow);
    if (!a) continue;
    a[end === "start" ? "startBinding" : "endBinding"] = { elementId: target, focus: 0, gap: 8 };
    // 目标也在这一批里（图片、公式……）：直接改刚画好的那个。
    const sibling = madeById.get(target);
    if (sibling) {
      const bound = [...(sibling.boundElements ?? [])];
      if (!bound.some((b: any) => b.id === arrow)) bound.push({ type: "arrow", id: arrow });
      sibling.boundElements = bound;
      continue;
    }
    if (!byId.has(target)) continue;
    const t = touchedById.get(target) ?? { ...byId.get(target)! };
    const bound = [...(t.boundElements ?? [])];
    if (!bound.some((b: any) => b.id === arrow)) bound.push({ type: "arrow", id: arrow });
    touchedById.set(target, { ...t, boundElements: bound });
  }
  const touched = [...touchedById.values()].map((e) => ({
    ...e,
    version: e.version + 1,
    versionNonce: Math.floor(Math.random() * 2 ** 31),
    updated: Date.now(),
  }));
  return { made, touched, files };
}

/** 人物、物件换了样子（Agent 改了表情、姿势）：编辑器里那张静止图片跟着换。只改本地，不升版本、不存回去。 */
export function syncFigures(els: readonly El[]): { elements: El[]; files: Record<string, any>[] } {
  const files: Record<string, any>[] = [];
  const elements = els.map((e) => {
    if (e.isDeleted || e.type !== "image" || !(e.customData?.dockActor || e.customData?.dockProp || e.customData?.dockBackdrop)) return e;
    const f = figureFile(e.id, e.customData);
    files.push(f);
    return e.fileId === f.id ? e : { ...e, fileId: f.id, status: "saved" };
  });
  return { elements, files };
}
