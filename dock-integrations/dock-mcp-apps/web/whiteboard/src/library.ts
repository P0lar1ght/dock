import { restoreElements } from "@excalidraw/excalidraw";
import type { LibraryItem, LibraryItems } from "@excalidraw/excalidraw/types";
import stampsCatalog from "../../../assets/stamps.json";

/* eslint-disable @typescript-eslint/no-explicit-any */

interface RawStampEntry {
  id: string;
  title: string;
  category: string;
  visual: string;
  tags: string[];
  width: number;
  height: number;
  labelIndex: number | null;
  elements: Record<string, any>[];
}

function hashSeed(input: string): number {
  let h = 2166136261;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  return (h >>> 0) || 1;
}

let cachedBuiltin: LibraryItem[] | null = null;

export function builtinLibraryItems(): LibraryItem[] {
  if (cachedBuiltin) return cachedBuiltin;
  const created = 1700000000000;
  const rawStamps = (stampsCatalog as { stamps: RawStampEntry[] }).stamps ?? [];
  cachedBuiltin = rawStamps.map((stamp, idx) => {
    const groupId = `dock-lib-grp:${stamp.id}`;
    const prepared = stamp.elements.map((el, eIdx) => {
      const existingGroups = Array.isArray(el.groupIds) ? el.groupIds : [];
      return {
        ...el,
        id: el.id || `dock-lib-${stamp.id}-${eIdx}`,
        seed: el.seed ?? hashSeed(`${stamp.id}:${eIdx}`),
        version: 1,
        versionNonce: hashSeed(`v:${stamp.id}:${eIdx}`),
        updated: created,
        isDeleted: false,
        groupIds: existingGroups.includes(groupId) ? existingGroups : [...existingGroups, groupId],
      };
    });
    const elements = restoreElements(prepared as never, null, {
      refreshDimensions: true,
      repairBindings: true,
    });
    return {
      id: `dock-stamp:${stamp.id}`,
      name: `${stamp.title} (${stamp.id})`,
      status: "published" as const,
      created: created + idx,
      elements: elements as never,
    };
  });
  return cachedBuiltin;
}

const STORAGE_KEY = "dock-whiteboard-personal-library-v1";

export function loadMergedLibraryItems(): LibraryItems {
  const builtins = builtinLibraryItems();
  const builtinIds = new Set(builtins.map((i) => i.id));
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) return builtins;
    const saved = JSON.parse(raw);
    if (!Array.isArray(saved)) return builtins;
    const personal = saved.filter(
      (item: any) =>
        item &&
        typeof item.id === "string" &&
        !builtinIds.has(item.id) &&
        !item.id.startsWith("dock-builtin-"),
    );
    return [...personal, ...builtins];
  } catch {
    return builtins;
  }
}

export function savePersonalLibraryItems(items: LibraryItems): void {
  const builtinIds = new Set(builtinLibraryItems().map((i) => i.id));
  try {
    const personal = items.filter((item) => !builtinIds.has(item.id));
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(personal));
  } catch {
    // 内存 shim 或空间不足时忽略，不影响白板运行
  }
}
