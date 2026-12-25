// 插件状态项（`status/list`）摆在哪：
// - 平时在右侧工具面板，跟着它那个插件面板的那一行；没有面板的单独一行。
// - 只有插件报警（warning / danger）才进输入框工具栏：那里留给「这条消息怎么发」的东西。

import type { StatusItem, SurfaceSummary, Tone } from "dock-core";

/** 要人看一眼的：出错在前，警告在后；同一档按登记先后。 */
export function alertsOf(items: StatusItem[]): StatusItem[] {
  return (["danger", "warning"] satisfies Tone[]).flatMap((tone) => items.filter((i) => i.tone === tone));
}

/** Dock 自己挂的「某插件出错」：回插件 id，点它去插件页看是哪一行；别的回 `null`。 */
export function faultyPlugin(item: StatusItem): string | null {
  return item.id.startsWith("plugin-fault:") ? item.id.slice("plugin-fault:".length) : null;
}

export interface PanelStatus {
  text: string;
  tone: Tone;
}

/**
 * 每个插件面板那一行后面写什么。
 *
 * 插件自己登记的状态优先；只有 `hud: true` 自动转来的（id 就是面板 id）才用那个。
 * 「出口 IP：未检测」跟在「出口 IP」后面只写「未检测」；和标题一模一样的不写。
 */
export function statusOfPanel(panel: SurfaceSummary, items: StatusItem[]): PanelStatus | null {
  const mine = items.filter((i) => i.surface === panel.id);
  const item = mine.find((i) => i.id !== panel.id) ?? mine[0];
  if (!item) return null;
  let text = item.text.trim();
  if (text.startsWith(panel.title)) {
    const rest = text.slice(panel.title.length).trimStart();
    if (!rest) return null;
    if (/^[：:·]/.test(rest)) text = rest.slice(1).trim();
  }
  return text ? { text, tone: item.tone } : null;
}

/** 没有面板可跟的：没写 `surface`，或者那个面板现在不在。 */
export function looseStatus(panels: SurfaceSummary[], items: StatusItem[]): StatusItem[] {
  const ids = new Set(panels.map((p) => p.id));
  return items.filter((i) => !i.surface || !ids.has(i.surface));
}
