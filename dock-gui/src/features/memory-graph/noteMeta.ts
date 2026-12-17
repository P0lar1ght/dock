// 笔记类型（frontmatter，见 dock-memory record.rs）在界面上的样子：标签、被谁替代、按类型筛选。
// 字段是 Dock 解析好给的（`MemoryNote.meta`），这里不再自己解析 YAML。

import type { MemoryGraph, MemoryNote, NoteMeta, NoteStatus, NoteType } from "./api";

const KIND_LABEL: Partial<Record<NoteType, string>> = { negative: "负向", claim: "认领" };
const STATUS_LABEL: Partial<Record<NoteStatus, string>> = { confirmed: "已确认", refuted: "已推翻" };

/** 类型 / 状态标签（默认的普通事实、进行中不标）：`["负向", "已推翻"]`。 */
export function metaLabels(meta: NoteMeta | null | undefined): string[] {
  if (!meta) return [];
  return [KIND_LABEL[meta.kind], STATUS_LABEL[meta.status]].filter((l): l is string => !!l);
}

/** 标签配色：负向红、认领琥珀、已确认绿，别的（已推翻、已被替代）灰。 */
export const labelTone = (label: string): "red" | "orange" | "green" | "gray" =>
  label === "负向" ? "red" : label === "认领" ? "orange" : label === "已确认" ? "green" : "gray";

/**
 * 被替代的笔记 → 替代它的那篇。和 Dock 的索引一个规则：`supersedes` 只在同一个 scope 里、
 * 按文件名（不分大小写）对；一篇被好几篇点名时取第一篇。
 */
export function supersededBy(notes: MemoryNote[]): Map<string, MemoryNote> {
  const byName = new Map<string, MemoryNote>();
  for (const n of notes) {
    for (const name of n.meta?.supersedes ?? []) {
      const key = `${n.scope}\u0000${name.toLowerCase()}`;
      if (!byName.has(key)) byName.set(key, n);
    }
  }
  const out = new Map<string, MemoryNote>();
  if (byName.size === 0) return out;
  for (const n of notes) {
    const winner = byName.get(`${n.scope}\u0000${n.name.toLowerCase()}`);
    if (winner && winner.id !== n.id) out.set(n.id, winner);
  }
  return out;
}

/** 这篇在图上怎么标：负向 / 认领描一圈；被推翻、被替代的淡下去。 */
export function nodeMark(note: MemoryNote | null, superseded: Map<string, MemoryNote>): { ring: "negative" | "claim" | null; faded: boolean } {
  const meta = note?.meta;
  return {
    ring: meta?.kind === "negative" ? "negative" : meta?.kind === "claim" ? "claim" : null,
    faded: !!note && (meta?.status === "refuted" || superseded.has(note.id)),
  };
}

const KIND_ALIASES: Record<string, NoteType> = {
  negative: "negative",
  负向: "negative",
  死路: "negative",
  claim: "claim",
  认领: "claim",
  fact: "fact",
  事实: "fact",
};
const STATUS_ALIASES: Record<string, NoteStatus> = {
  open: "open",
  进行中: "open",
  confirmed: "confirmed",
  已确认: "confirmed",
  refuted: "refuted",
  已推翻: "refuted",
};

/**
 * 搜索框 / 按条件着色里的一条查询：普通的词（标题、文件名、正文里都要有）加上类型条件。
 * 类型条件：`kind:negative`（`类型:负向`）、`status:refuted`（`状态:已推翻`）、`is:superseded`
 * （`已被替代`）。同一种条件写几个是「其一」，不同种之间是「都要」。认不出的 `键:值` 当普通词。
 */
export interface NoteQuery {
  words: string;
  kinds: Set<NoteType>;
  statuses: Set<NoteStatus>;
  superseded: boolean;
}

export function parseNoteQuery(query: string): NoteQuery {
  const words: string[] = [];
  const q: NoteQuery = { words: "", kinds: new Set(), statuses: new Set(), superseded: false };
  for (const token of query.trim().split(/\s+/).filter(Boolean)) {
    const m = token.match(/^(kind|类型|status|状态|is)[:：](.+)$/i);
    const key = m?.[1].toLowerCase();
    const value = m?.[2].toLowerCase() ?? "";
    if ((key === "kind" || key === "类型") && KIND_ALIASES[value]) q.kinds.add(KIND_ALIASES[value]);
    else if ((key === "status" || key === "状态") && STATUS_ALIASES[value]) q.statuses.add(STATUS_ALIASES[value]);
    else if ((key === "is" && value === "superseded") || token === "已被替代") q.superseded = true;
    else words.push(token);
  }
  q.words = words.join(" ");
  return q;
}

/** 有没有类型条件（没有就只按词搜）。 */
export const hasMetaFilter = (q: NoteQuery) => q.kinds.size > 0 || q.statuses.size > 0 || q.superseded;

/** 这篇合不合类型条件。老版本的 Dock 不给 `meta`：当普通事实、进行中。 */
export function matchesMeta(note: MemoryNote, q: NoteQuery, superseded: Map<string, MemoryNote>): boolean {
  const kind = note.meta?.kind ?? "fact";
  const status = note.meta?.status ?? "open";
  if (q.kinds.size && !q.kinds.has(kind)) return false;
  if (q.statuses.size && !q.statuses.has(status)) return false;
  if (q.superseded && !superseded.has(note.id)) return false;
  return true;
}

/** 合类型条件的那些笔记；没有类型条件是 `null`（不限）。 */
export function metaMatches(graph: MemoryGraph, q: NoteQuery, superseded: Map<string, MemoryNote>): Set<string> | null {
  if (!hasMetaFilter(q)) return null;
  return new Set(graph.notes.filter((n) => matchesMeta(n, q, superseded)).map((n) => n.id));
}
