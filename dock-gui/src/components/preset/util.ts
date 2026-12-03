// 预设编辑器的样式串和小函数。单独放：组件文件只导出组件，Fast Refresh 才不整页重挂。

export const input =
  "motion-colors h-9 w-full rounded-lg border border-[#d1d1d6] bg-white px-3 text-[13px] text-ink shadow-[0px_1px_0px_rgba(0,0,0,0.05)] outline-none select-text placeholder:text-ink-5 focus:border-accent";
export const inputError = "border-[#ff3b30] bg-[#fff5f5] focus:border-[#ff3b30]";
export const inputLocked = "border-line-strong bg-[#f2f2f7] text-ink-3";

/** 按字符数算「+N / -N 字符」。 */
export function charDelta(before: string, after: string): string {
  const d = [...after].length - [...before].length;
  return d === 0 ? "内容改动" : `${d > 0 ? "+" : ""}${d} 字符`;
}

/** 复制子代理时起一个不重名的 id（汉字 id 追加「副本」，其余追加 -copy / -copy-N）。 */
export function copyId(id: string, taken: string[]): string {
  const cjk = /^[㐀-鿿]+$/.test(id);
  for (let n = 1; n < 100; n++) {
    const next = cjk ? `${id}副本${n > 1 ? "一二三四五六七八九"[n - 2] ?? n : ""}` : `${id}-copy${n > 1 ? `-${n}` : ""}`;
    if (!taken.includes(next)) return next;
  }
  return `${id}-${Date.now()}`;
}

export type Mode = "all" | "pick" | "none";

/** `[]` 既是「不用工具」也是「自选但还没勾」：`picking` 说明用户正停在自选里。 */
export function modeOf(tools: string[] | null, picking = false): Mode {
  return tools === null ? "all" : tools.length === 0 && !picking ? "none" : "pick";
}

/** 侧栏 / 名册上的工具数说明。 */
export function toolCountLabel(tools: string[] | null): string {
  return tools === null ? "全部工具" : tools.length === 0 ? "不用工具" : `${tools.length} 个工具`;
}

// ---- 常驻 / 按需（预设 YAML 的 resident_tools / on_demand_tools，写法：全名或 `前缀*`）----

/** `name` 命中名单吗：全名相等，或命中 `前缀*`（单独的 `*` 不算）。同 Dock 的 resident_matches。 */
export function listMatches(list: readonly string[] | null | undefined, name: string): boolean {
  return (list ?? []).some((e) => (e.endsWith("*") ? e.length > 1 && name.startsWith(e.slice(0, -1)) : e === name));
}

/** 发现口自己永远常驻：藏起来就再也找不回别的工具。 */
export const DISCOVERY_TOOLS = ["search_tool", "use_tool"];

export type Tier = "resident" | "onDemand";

/** 一个工具在这份名单下是常驻还是按需（两边都命中时常驻优先，同 Dock）。 */
export function tierOf(name: string, resident: readonly string[] | undefined, onDemand: readonly string[] | null | undefined): Tier {
  if (DISCOVERY_TOOLS.includes(name) || listMatches(resident, name)) return "resident";
  return listMatches(onDemand, name) ? "onDemand" : "resident";
}

/** 改不了档位的原因：发现口，或被常驻名单里的前缀盖住（只能去掉那个前缀）。 */
export function tierLock(name: string, resident: readonly string[] | undefined): string | null {
  if (DISCOVERY_TOOLS.includes(name)) return "search_tool / use_tool 永远常驻";
  const prefix = (resident ?? []).find((e) => e.endsWith("*") && listMatches([e], name));
  return prefix ? `被常驻前缀 ${prefix} 盖住` : null;
}

/** 把一个工具改成常驻 / 按需，回新的两份名单（只动全名条目，前缀不拆）。 */
export function withTier(
  name: string,
  tier: Tier,
  resident: readonly string[] | undefined,
  onDemand: readonly string[] | null | undefined,
): { residentTools: string[]; onDemandTools: string[] } {
  let r = [...(resident ?? [])];
  let o = [...(onDemand ?? [])];
  if (tier === "onDemand") {
    r = r.filter((e) => e !== name);
    if (!listMatches(o, name)) o.push(name);
  } else {
    o = o.filter((e) => e !== name);
    // 还被按需前缀（`canvas_*`）命中：写进常驻，常驻优先。
    if (listMatches(o, name) && !listMatches(r, name)) r.push(name);
  }
  return { residentTools: r, onDemandTools: o };
}

/** 名单型字段的说明：`null` = 全部。 */
export function scopeLabel(list: readonly string[] | null | undefined, all: string, unit: string): string {
  return list == null ? all : list.length === 0 ? `不用${unit}` : `${list.length} 个${unit}`;
}
