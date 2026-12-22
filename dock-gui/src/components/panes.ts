// 右侧那一栏开着哪些面板：标签 / 书页的顺序和翻到哪页。经典界面和 Spatial 各有一份，规则同一套。

import { panelFor } from "../features/registry.ts";
import type { SidePanel } from "./ToolPanel";

/** 打开的面板：`kinds` 是标签 / 书页顺序（开的先后，翻页不挪位），`active` 是翻到的那页。 */
export type Panes = { kinds: SidePanel[]; active: SidePanel | null };

export const NO_PANES: Panes = { kinds: [], active: null };

/** 和 kind 算同一种：登记成 `single` 的功能面板同前缀只留一页（两个「审查」合成一页，用面板里的下拉切）。 */
function samePane(kind: SidePanel): (k: SidePanel) => boolean {
  const prefix = kind.includes(":") ? kind.slice(0, kind.indexOf(":")) : null;
  const single = prefix !== null && !!panelFor(kind)?.single;
  return (k) => k === kind || (single && k.startsWith(`${prefix}:`));
}

/** 去掉几页：翻到的那页被去掉就翻到它左边那页（左边是翻过的，多半刚看过），左边没有就右边。 */
function dropPanes(p: Panes, gone: (k: SidePanel) => boolean): Panes {
  const kinds = p.kinds.filter((k) => !gone(k));
  if (!kinds.length) return NO_PANES;
  if (p.active !== null && !gone(p.active)) return { kinds, active: p.active };
  const at = p.active === null ? p.kinds.length : p.kinds.indexOf(p.active);
  const left = p.kinds.slice(0, at).filter((k) => !gone(k)).pop();
  const right = p.kinds.slice(at + 1).find((k) => !gone(k));
  return { kinds, active: left ?? right ?? kinds[kinds.length - 1] };
}

/**
 * 翻到这一页：开着就翻过去（标签不挪位），没开就加在最后。
 * 同前缀只留一页的功能面板就地换掉那一页，位置不变。
 */
export function frontPane(p: Panes, kind: SidePanel): Panes {
  if (p.kinds.includes(kind)) return { kinds: p.kinds, active: kind };
  const same = samePane(kind);
  const at = p.kinds.findIndex(same);
  if (at < 0) return { kinds: [...p.kinds, kind], active: kind };
  return { kinds: p.kinds.flatMap((k, i) => (i === at ? [kind] : same(k) ? [] : [k])), active: kind };
}

/** 快捷键 / 快捷面板：每种面板一个开关。翻到的就是它就合上，开着没翻到就翻过去，没开就打开。 */
export function togglePane(p: Panes, kind: SidePanel): Panes {
  const same = samePane(kind);
  if (p.active !== null && same(p.active)) return dropPanes(p, same);
  const open = p.kinds.filter(same);
  return frontPane(p, open[open.length - 1] ?? kind);
}

/** 关掉这一页。 */
export function closePane(p: Panes, kind: SidePanel): Panes {
  return p.kinds.includes(kind) ? dropPanes(p, (k) => k === kind) : p;
}
