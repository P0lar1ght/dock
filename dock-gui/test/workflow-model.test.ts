// 流程图怎么分步、怎么换成人话（components/workflow/model.ts）。
import assert from "node:assert/strict";
import { test } from "node:test";

import { doingOf, itemsOf, loopLabel, outputOf, sectionsOf, statusWord, whenLabel, whoOf, withinLabel } from "../src/components/workflow/model.ts";
import type { AgentSpec, FlowNode, FlowOutline } from "../src/components/plugins/outline.ts";

type Loose = Record<string, unknown> & { type: string };
/** 省掉每个节点都要写的 `line` / `note`。 */
const n = (node: Loose) => ({ line: 1, note: null, ...node }) as unknown as FlowNode;
const spec = (patch: Partial<AgentSpec> = {}): AgentSpec => ({
  label: "甲", title: null, output: null, mode: null, model: null, effort: null, phase: null, role: null, prompt: "", schema: [], over: [], overNotes: [], line: 1, ...patch,
});
const phase = (title: string) => n({ type: "phase", title });
const agent = (patch: Partial<AgentSpec> = {}) => n({ type: "agent", agent: spec(patch) });
const finish = (status: string[] = [], note: string | null = null) => n({ type: "finish", status, keys: [], text: "", note });
const branch = (note: string | null, yes: FlowNode[], no: FlowNode[] = [], cond = "x == ()") => n({ type: "branch", cond, yes, no, note });
const outline = (nodes: FlowNode[], phases: { title: string; detail: string }[] = []): FlowOutline => ({
  meta: { name: "x", title: null, examples: [], description: null, whenToUse: null, phases },
  nodes,
});

test("写在条件里的 phase 提到主线上：编号不跳，带上什么时候跳过", () => {
  const sections = sectionsOf(
    outline(
      [
        phase("审查"),
        agent(),
        n({ type: "log", text: "找完了" }),
        branch("快速模式", [], [branch("有可疑问题", [phase("核实"), agent()])]),
        phase("报告"),
        finish(["clean"]),
      ],
      [{ title: "核实", detail: "逐条对照" }],
    ),
  );
  assert.deepEqual(sections.map((s) => [s.no, s.title, s.within.map(withinLabel)]), [
    [1, "审查", []],
    [2, "核实", ["快速模式时跳过，有可疑问题才做"]],
    [3, "报告", []],
  ]);
  assert.equal(sections[1].detail, "逐条对照");
});

test("循环里的几步也在主线上；块结束后接着的步骤另起一格，不算进里面", () => {
  const sections = sectionsOf(
    outline([phase("准备"), agent(), n({ type: "loop", hint: "for r in 0 .. 3", note: "最多三轮", body: [phase("查"), agent(), phase("修"), agent()] }), agent({ label: "收尾" }), phase("查")]),
  );
  assert.deepEqual(sections.map((s) => [s.no, s.title, s.within.map(withinLabel)]), [
    [1, "准备", []],
    [2, "查", ["重复：最多三轮"]],
    [3, "修", ["重复：最多三轮"]],
    [null, null, []],
    // 同一步再出现：还是它原来的号。
    [2, "查", []],
  ]);
});

test("开头的参数检查并进第一步；开头真有活干就单列", () => {
  const gate = n({ type: "gate", gate: "pause", kind: "user", message: "没给问题。请重跑" });
  const merged = sectionsOf(outline([branch("没给问题", [gate]), phase("拆"), agent()]));
  assert.deepEqual(merged.map((s) => [s.title, s.nodes.length]), [["拆", 2]]);
  const kept = sectionsOf(outline([agent(), phase("拆"), agent()]));
  assert.deepEqual(kept.map((s) => s.title), [null, "拆"]);
});

test("提前结束写成一行：什么时候 → 去哪；一样的并起来，失败的标红", () => {
  const gate = (message: string) => n({ type: "gate", gate: "pause", kind: "user", message });
  const items = itemsOf([
    branch("没给参数", [gate("x")]),
    branch("没给参数", [gate("x")]),
    branch(null, [gate("没有范围。重跑")]),
    branch("没有改动", [n({ type: "file", op: "write", name: "r.md" }), finish(["clean"])]),
    branch("没交回结果", [finish(["failed"])]),
    branch("找到了", [], [finish(["partial"])]),
    branch(null, [finish([], "留个记录就走")]),
  ]);
  assert.deepEqual(
    items.map((i) => (i.type === "aside" ? [i.when, i.then, i.tone, i.nodes.length] : i.type)),
    [
      ["没给参数", "停下，说明原因", "warn", 2],
      ["特定情况下", "停下：没有范围", "warn", 1],
      ["没有改动", "到此结束", "plain", 1],
      ["没交回结果", "失败结束", "bad", 1],
      ["不是「找到了」", "到此结束，标为部分完成", "plain", 1],
      ["特定情况下", "留个记录就走", "plain", 1],
    ],
  );
});

test("出错兜底、写报告、日志各归各位", () => {
  const items = itemsOf([
    n({ type: "try", note: "不拆了，直接查", body: [agent()], catch: [n({ type: "log", text: "失败" })] }),
    n({ type: "log", text: "拆成 {n} 个" }),
    n({ type: "file", op: "write", name: "report.md" }),
    finish(["verified", "partial"]),
  ]);
  assert.deepEqual(items.map((i) => i.type), ["agents", "aside", "detail", "end"]);
  const [, aside, , end] = items;
  assert.ok(aside.type === "aside" && aside.when === "出错时" && aside.then === "不拆了，直接查");
  assert.ok(end.type === "end" && end.file === "report.md");
  assert.deepEqual(end.type === "end" && end.status.map((s) => s.text), ["已核实", "部分完成"]);
});

test("子代理：去掉编号像个称呼；占位不当说明；没写说明有通用说法", () => {
  assert.equal(whoOf(spec({ label: "调研员-{i + 1}" })), "调研员");
  assert.equal(whoOf(spec({ label: "vote-{item}-{v}" })), "vote");
  assert.equal(whoOf(spec({ label: "{x}" })), "子代理");
  assert.equal(doingOf(spec({ title: "{q}", over: ["for q in qs"], overNotes: ["每个小问题"] }), true), "每个小问题一个，同时跑");
  assert.equal(doingOf(spec({ title: "看一遍", over: ["for q in qs"], overNotes: [] }), true), "看一遍 · 每一项一个，同时跑");
  assert.equal(doingOf(spec(), false), "");
  const field = (name: string, title: string | null) => ({ name, title, type: "string", required: true, description: "", values: [], fields: [] });
  assert.equal(outputOf(spec({ output: "问题清单", schema: [field("a", null)] })), "问题清单");
  assert.equal(outputOf(spec({ schema: [field("a", "论据"), field("b", null)] })), "论据");
  assert.equal(outputOf(spec({ schema: ["a", "b", "c", "d"].map((x) => field(x, null)) })), "a、b、c…");
  assert.equal(outputOf(spec()), "一段文字");
  assert.equal(statusWord("自定义").text, "自定义");
  assert.equal(loopLabel({ hint: "for r in 0 .. 3", note: null }), "重复 3 次");
  assert.equal(loopLabel({ hint: "for f in files", note: null }), "逐个处理");
  assert.equal(loopLabel({ hint: "while more", note: null }), "重复到满足条件");
  assert.equal(whenLabel([{ text: "x", negated: false, note: null, line: 1 }]), "满足条件才做");
});
