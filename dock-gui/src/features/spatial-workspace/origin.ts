// 会话从哪来：卡片上那一行「分自〈父会话〉· 怎么分的」。
// 「怎么分的」用 dock/lineage 的 lineageLabel（经典界面同一份）。

import { lineageLabel } from "../../dock/lineage";
import type { SessionSummary } from "../../model";

export { lineageLabel };

/** 卡片上那一行来源：「分自〈父会话标题〉· 怎么分的」。父会话不在这台的列表里就只写怎么分的。 */
export function originOf(s: SessionSummary, siblings: SessionSummary[]): string | null {
  if (!s.lineage) return null;
  const parent = siblings.find((p) => p.id === s.lineage!.parent);
  return parent ? `分自「${parent.title || "新对话"}」· ${lineageLabel(s.lineage)}` : lineageLabel(s.lineage);
}
