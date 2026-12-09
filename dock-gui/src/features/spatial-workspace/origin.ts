// 会话从哪来：卡片上那一行「分自〈父会话〉· 怎么分的」、来源箭头上的字。

import type { Lineage } from "dock-core";
import type { SessionSummary } from "../../model";

/** 怎么分出来的：谁分出来的、带没带上下文、第几轮。 */
export function lineageLabel(l: Lineage): string {
  // `from`（升格）是较新的 Dock 才有的字段：老的没有就当不是升格来的。
  const who = (l as Lineage & { from?: string | null }).from
    ? "升格"
    : (({ model: "模型分出", user: "分出", workflow: "工作流", plugin: "插件起的" }) as Record<string, string>)[l.by] ?? "分出";
  const how = l.context === "fork" ? "带上下文" : "空白";
  const turn = l.at.turn !== null ? ` · 第 ${l.at.turn + 1} 轮` : "";
  return `${who} · ${how}${turn}`;
}

/** 卡片上那一行来源：「分自〈父会话标题〉· 怎么分的」。父会话不在这台的列表里就只写怎么分的。 */
export function originOf(s: SessionSummary, siblings: SessionSummary[]): string | null {
  if (!s.lineage) return null;
  const parent = siblings.find((p) => p.id === s.lineage!.parent);
  return parent ? `分自「${parent.title || "新对话"}」· ${lineageLabel(s.lineage)}` : lineageLabel(s.lineage);
}
