// `[toolset.web_search] sources`：用哪些搜索来源、按什么顺序试。不写 = 全部，按默认顺序。

export const SEARCH_SOURCES = ["kimi", "minimax", "exa", "grok"] as const;
export type SearchSource = (typeof SEARCH_SOURCES)[number];

/** 配置值 → 设置页的行：开着的按顺序在前，关掉的在后。 */
export function sourceRows(configured: string[] | null): { id: SearchSource; on: boolean }[] {
  const wanted = (configured ?? SEARCH_SOURCES).map((s) => s.trim().toLowerCase());
  const on = [...new Set(wanted)].filter((s): s is SearchSource => (SEARCH_SOURCES as readonly string[]).includes(s));
  return [...on.map((id) => ({ id, on: true })), ...SEARCH_SOURCES.filter((id) => !on.includes(id)).map((id) => ({ id, on: false }))];
}

/** 开着的来源 → 要写的配置值；和默认一样就不写（`null`）。 */
export const sourcesValue = (on: SearchSource[]): SearchSource[] | null => (on.join() === SEARCH_SOURCES.join() ? null : on);
