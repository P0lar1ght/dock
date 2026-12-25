// 会话来源（docs/SUBAGENT-FORK.md 第 4 节）在界面上的样子：一句话怎么分的、侧栏按来源排成树、
// 某个会话从哪一轮分出了谁。侧栏、会话头、对话流、Spatial Workspace 共用。

import type { Lineage } from "dock-core";
import type { SessionSummary } from "../model";

const BY: Record<string, string> = { model: "模型分出", user: "分出", workflow: "工作流", plugin: "插件起的" };

/** 怎么分出来的：「模型分出 · 带上下文 · 第 3 轮」。升格来的写「升格」。 */
export function lineageLabel(l: Lineage): string {
  const who = l.from ? "升格" : (BY[l.by] ?? "分出");
  const how = l.context === "fork" ? "带上下文" : "空白";
  const turn = l.at.turn !== null ? ` · 第 ${l.at.turn + 1} 轮` : "";
  return `${who} · ${how}${turn}`;
}

/** 列表里每个会话排在哪、缩进几层：分出来的紧跟在来源后面（来源不在这份列表里的照原位）。 */
export interface TreeRow {
  session: SessionSummary;
  depth: number;
}

/** 最多缩这么多层：再深也按这一层画，侧栏放得下。 */
const MAX_DEPTH = 3;

export function lineageTree(list: SessionSummary[]): TreeRow[] {
  const here = new Set(list.map((s) => s.id));
  const kids = new Map<string, SessionSummary[]>();
  for (const s of list) {
    const p = s.lineage?.parent;
    if (p && p !== s.id && here.has(p)) kids.set(p, [...(kids.get(p) ?? []), s]);
  }
  const out: TreeRow[] = [];
  const seen = new Set<string>();
  const visit = (s: SessionSummary, depth: number) => {
    if (seen.has(s.id)) return;
    seen.add(s.id);
    out.push({ session: s, depth: Math.min(depth, MAX_DEPTH) });
    for (const k of kids.get(s.id) ?? []) visit(k, depth + 1);
  };
  for (const s of list) {
    const p = s.lineage?.parent;
    if (!p || p === s.id || !here.has(p)) visit(s, 0);
  }
  // 成环的（不该有）也别丢：照原位补上。
  for (const s of list) visit(s, 0);
  return out;
}

/** 「最近」里要列的：上面展开着的项目里真列出来的（`listed`）不再重复；收在「显示更多」里的照样列。 */
export const recentOutside = (recent: SessionSummary[], listed: ReadonlySet<string>): SessionSummary[] =>
  listed.size === 0 ? recent : recent.filter((s) => !listed.has(s.id));

/** 从 `parent` 分出去的会话，按它们分出的那一轮（用户消息序号）分好。没记轮次的放在 `null` 下。 */
export function forksByTurn(sessions: SessionSummary[], parent: string): Map<number | null, SessionSummary[]> {
  const out = new Map<number | null, SessionSummary[]>();
  for (const s of sessions) {
    if (s.lineage?.parent !== parent || s.id === parent) continue;
    const t = s.lineage.at.turn;
    out.set(t, [...(out.get(t) ?? []), s]);
  }
  return out;
}
