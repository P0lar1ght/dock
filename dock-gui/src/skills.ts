// 技能页用的纯函数：分组、搜索、把 `dock-gui-e2e` 写成好读的标题、去掉 SKILL.md 的头。

import type { SkillRow } from "./dock/settingsApi";

/** 整段大写的缩写；别的只大写首字母。 */
const UPPER = new Set("ai api aws cdk ci cli css csv cua db e2e gui html iam ios js json llm mcp pdf pr qa sdk sql ssh tts tui ui url ux vps xml yaml".split(" "));

export const skillTitle = (name: string) =>
  name
    .split("-")
    .map((w) => (UPPER.has(w) ? w.toUpperCase() : w.charAt(0).toUpperCase() + w.slice(1)))
    .join(" ");

export interface SkillGroupRows {
  kind: "user" | "project" | "builtin";
  project: string | null;
  rows: SkillRow[];
}

/** 个人 → 各项目（按 Dock 给的先后）→ Dock 自带；空组不出现。 */
export function groupSkills(skills: SkillRow[]): SkillGroupRows[] {
  const projects = new Map<string, SkillRow[]>();
  for (const s of skills) if (s.project) projects.set(s.project, [...(projects.get(s.project) ?? []), s]);
  const groups: SkillGroupRows[] = [
    { kind: "user", project: null, rows: skills.filter((s) => !s.project && !s.builtin) },
    ...[...projects].map(([project, rows]) => ({ kind: "project" as const, project, rows })),
    { kind: "builtin", project: null, rows: skills.filter((s) => !s.project && s.builtin) },
  ];
  return groups.filter((g) => g.rows.length > 0);
}

/** 每个词都要在名字、标题或说明里出现。 */
export function matchSkill(s: SkillRow, query: string): boolean {
  const text = `${s.name} ${skillTitle(s.name)} ${s.description}`.toLowerCase();
  return query
    .toLowerCase()
    .split(/\s+/)
    .every((word) => text.includes(word.replace(/^\//, "")));
}

/** 去掉开头那段 `--- … ---`（名字和说明已经单独显示了）。 */
export function skillBody(raw: string): string {
  const m = /^\uFEFF?\s*---\r?\n[\s\S]*?\r?\n---[^\n]*(?:\n|$)/.exec(raw);
  return (m ? raw.slice(m[0].length) : raw).trim();
}
