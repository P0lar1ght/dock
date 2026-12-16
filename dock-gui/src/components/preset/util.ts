// 预设编辑器的样式串和小函数。单独放：组件文件只导出组件，Fast Refresh 才不整页重挂。

import type { PresetDraft, SharedStateDraft, TeamDraft } from "../../model";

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
    // 还被按需前缀（`scheduler_*`）命中：写进常驻，常驻优先。
    if (listMatches(o, name) && !listMatches(r, name)) r.push(name);
  }
  return { residentTools: r, onDemandTools: o };
}

/** 名单型字段的说明：`null` = 全部。 */
export function scopeLabel(list: readonly string[] | null | undefined, all: string, unit: string): string {
  return list == null ? all : list.length === 0 ? `不用${unit}` : `${list.length} 个${unit}`;
}

// ---- 分组 / 共享状态（`teams` / `sharedState`） ----


/** 主代理在 `sharedState.owner` 里的写法。 */
export const MAIN_OWNER = "main";

/** 角色改了 id：分组成员、枢纽、共享状态的写入人跟着改。 */
export function renameRole(d: PresetDraft, from: string, to: string): Partial<PresetDraft> {
  if (!from || from === to) return {};
  const swap = (id: string) => (id === from ? to : id);
  return {
    teams: d.teams?.map((t) => ({ ...t, members: t.members.map(swap), hub: t.hub ? swap(t.hub) : t.hub })),
    sharedState: d.sharedState?.map((s) => ({ ...s, owner: s.owner ? swap(s.owner) : s.owner })),
  };
}

/** 删了角色：从组里摘掉（不到两人的组整组去掉），共享状态的写入人清空。同 Dock 的修剪。 */
export function dropRole(d: PresetDraft, id: string): Partial<PresetDraft> {
  if (!id) return {};
  return {
    teams: d.teams
      ?.map((t) => ({ ...t, members: t.members.filter((m) => m !== id), hub: t.hub === id ? null : t.hub }))
      .filter((t) => t.members.length >= 2),
    sharedState: d.sharedState?.map((s) => (s.owner === id ? { ...s, owner: null } : s)),
  };
}

/** 保存前的检查（Dock 也会拒，这里先标出来）：回一句句问题。 */
export function collabProblems(d: PresetDraft): string[] {
  const roles = new Set(d.agents.map((a) => a.id));
  const out: string[] = [];
  const seen = new Map<string, string>();
  (d.teams ?? []).forEach((t: TeamDraft, i) => {
    const label = t.name.trim() || `第 ${i + 1} 组`;
    if (!t.name.trim()) out.push(`第 ${i + 1} 组没有组名`);
    if ([...t.name.trim()].length > 40) out.push(`组「${label}」的名字超过 40 字`);
    if (t.members.length < 2) out.push(`组「${label}」至少要两个成员`);
    for (const m of t.members) {
      if (!roles.has(m)) out.push(`组「${label}」里的 ${m} 不在子代理名册里`);
      const other = seen.get(m);
      if (other) out.push(`${m} 同时在组「${other}」和「${label}」里`);
      seen.set(m, label);
    }
    if (t.hub && !t.members.includes(t.hub)) out.push(`组「${label}」的枢纽不在组里`);
  });
  (d.sharedState ?? []).forEach((s: SharedStateDraft, i) => {
    const path = s.path?.trim();
    const memory = s.memory?.trim();
    if (!path && !memory) out.push(`第 ${i + 1} 条共享状态没写路径或记忆笔记`);
    if (path && (path.startsWith("/") || path.startsWith("~") || path.split("/").includes("..")))
      out.push(`共享状态 ${path} 要写工作区里的相对路径`);
    if (memory && /[\s/\\]/.test(memory)) out.push(`记忆笔记 ${memory} 只写文件名`);
    if (s.owner && s.owner !== MAIN_OWNER && !roles.has(s.owner)) out.push(`共享状态的写入人 ${s.owner} 不在名册里`);
  });
  return out;
}

/** 预览里一条提醒的标题：`<system-reminder>` 下面第一行（`# 长期记忆` → 长期记忆）。 */
export function reminderTitle(text: string): string {
  const body = text.replace(/^<system-reminder>\s*/, "");
  const first = body.split("\n").find((l) => l.trim()) ?? "";
  const tag = first.match(/^<([a-z-]+)>/)?.[1];
  const named: Record<string, string> = { agents: "工程规约（AGENTS.md）", memory: "长期记忆" };
  if (tag && named[tag]) return named[tag];
  const clean = first.replace(/^#+\s*/, "").trim();
  return [...clean].length > 40 ? `${[...clean].slice(0, 40).join("")}…` : clean || "提醒";
}

/** 系统提示各段的中文名。 */
export function promptPartLabel(id: string): string {
  switch (id) {
    case "base":
      return "Dock 基础提示";
    case "persona":
      return "角色提示词";
    case "persona-replace":
      return "角色提示词（整份替换）";
    case "collab":
      return "协作方式";
    default:
      return id;
  }
}
