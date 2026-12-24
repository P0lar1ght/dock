import assert from "node:assert/strict";
import { test } from "node:test";
import { groupSkills, matchSkill, skillBody, skillTitle } from "../src/skills.ts";
import type { SkillRow } from "../src/dock/settingsApi.ts";

const row = (name: string, more: Partial<SkillRow> = {}): SkillRow => ({
  name,
  description: "",
  scope: "用户",
  path: `/h/.dock/skills/${name}/SKILL.md`,
  userInvocable: true,
  enabled: true,
  builtin: false,
  shared: false,
  project: null,
  shadowed: false,
  shadowedIn: [],
  ...more,
});

test("标题：连字符断词，常见缩写整段大写", () => {
  assert.equal(skillTitle("dock-gui-e2e"), "Dock GUI E2E");
  assert.equal(skillTitle("create-pr"), "Create PR");
  assert.equal(skillTitle("commit"), "Commit");
});

test("分组：个人在前、自带在后，项目按先后，没有的组不出现", () => {
  const groups = groupSkills([
    row("dock-harness", { builtin: true }),
    row("mine"),
    row("b", { project: "/p/two" }),
    row("a", { project: "/p/one" }),
    row("c", { project: "/p/two" }),
  ]);
  assert.deepEqual(
    groups.map((g) => [g.kind, g.project, g.rows.map((r) => r.name)]),
    [
      ["user", null, ["mine"]],
      ["project", "/p/two", ["b", "c"]],
      ["project", "/p/one", ["a"]],
      ["builtin", null, ["dock-harness"]],
    ],
  );
  assert.deepEqual(groupSkills([]), []);
});

test("搜索：名字、标题、说明都认，几个词都要有，前面带斜杠也行", () => {
  const s = row("create-pr", { description: "把改动开成一个合并请求" });
  assert.ok(matchSkill(s, ""));
  assert.ok(matchSkill(s, "/create-pr"));
  assert.ok(matchSkill(s, "Create PR"));
  assert.ok(matchSkill(s, "合并 pr"));
  assert.ok(!matchSkill(s, "合并 commit"));
});

test("正文：只去掉开头那段头，正文里的分隔线留着", () => {
  assert.equal(skillBody("---\nname: a\ndescription: b\n---\n\n# 标题\n\n---\n\n尾\n"), "# 标题\n\n---\n\n尾");
  assert.equal(skillBody("---\r\nname: a\r\n---\r\n正文"), "正文");
  assert.equal(skillBody("# 没有头\n---\n别的\n---\n"), "# 没有头\n---\n别的\n---");
  assert.equal(skillBody("---\nname: a\n---"), "");
});
