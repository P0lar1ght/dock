import assert from "node:assert/strict";
import { test } from "node:test";
import { EMPTY_THREAD, type ThreadState, type Turn, type TurnItem } from "dock-core";

import { activityOfTool, doingOf, lastLine, thoughtLine } from "../src/dock/activity.ts";
import { agentPerson, personOf, sessionPerson } from "../src/features/spatial-workspace/figure.ts";

const turn = (items: TurnItem[], over: Partial<Turn> = {}): Turn => ({ id: "t1", status: "running", error: null, startedAt: 100, endedAt: null, items, ...over });
const thread = (...turns: Turn[]): ThreadState => ({ ...EMPTY_THREAD, turns });
const tool = (id: string, name: string, args: Record<string, unknown>, status: "running" | "completed" | "failed" = "running"): TurnItem => ({
  kind: "tool", id, name, arguments: args, output: "", status, startedAt: 200, endedAt: status === "running" ? null : 300, images: [],
});
const think = (text: string): TurnItem => ({ kind: "reasoning", id: "r", text, startedAt: 150, endedAt: null });

test("工具名 → 在干什么", () => {
  const kinds = Object.fromEntries(
    ["bash", "grep", "read_file", "search_replace", "write_file", "todo_write", "task", "project_task", "memory_search", "web_search", "browser_navigate", "mcp_canvas__canvas_run_steps", "ask_user_question", "什么都不像"].map((n) => [n, activityOfTool(n)]),
  );
  assert.deepEqual(kinds, {
    bash: "run", grep: "search", read_file: "read", search_replace: "write", write_file: "write", todo_write: "plan", task: "delegate", project_task: "delegate", memory_search: "recall",
    web_search: "browse", browser_navigate: "browse", mcp_canvas__canvas_run_steps: "draw", ask_user_question: "wait", 什么都不像: "run",
  });
});

test("一轮从头到尾：听着 → 想 → 干活 → 找到了 → 没成 → 讲 → 干完", () => {
  const kind = (...items: TurnItem[]) => doingOf(thread(turn(items))).kind;
  assert.equal(doingOf(EMPTY_THREAD).kind, "idle");
  assert.equal(kind(), "listen");
  assert.equal(kind(think("先看看。")), "think");
  assert.equal(kind(tool("a", "grep", { pattern: "x" })), "search");
  assert.equal(kind(tool("a", "grep", {}, "completed")), "got");
  assert.equal(kind(tool("a", "bash", {}, "completed")), "think");
  assert.equal(kind(tool("a", "bash", {}, "failed")), "oops");
  assert.equal(kind({ kind: "text", id: "x", text: "好。" }), "talk");
  assert.equal(doingOf(thread(turn([], { status: "completed", endedAt: 900 }))).kind, "done");
  assert.equal(doingOf(thread(turn([], { status: "failed", error: "没额度", endedAt: 900 }))).kind, "error");
  assert.equal(doingOf(thread(turn([], { status: "cancelled", endedAt: 900 }))).kind, "idle", "你叫停的：不难过也不庆祝");
});

test("站在哪、对着什么：并行的看最上面还没完的那个；按需工具认里面那颗", () => {
  const d = doingOf(thread(turn([tool("a", "grep", {}, "completed"), tool("b", "read_file", { target_file: "/p/src/cart.ts" }), tool("c", "bash", { command: "npm test" })])));
  assert.deepEqual([d.at, d.kind, d.text, d.since], ["b", "read", "cart.ts", 200]);
  const u = doingOf(thread(turn([tool("a", "use_tool", { tool_name: "web_fetch", tool_input: { url: "https://a.dev/x" } })])));
  assert.deepEqual([u.kind, u.text], ["browse", "https://a.dev/x"]);
  // 模型还在写参数的那次也算数。
  assert.equal(doingOf(thread(turn([think("想好了")])), [tool("w", "write_file", { file_path: "a.md" })]).kind, "write");
});

test("等你点头压过别的", () => {
  const ask: TurnItem = { kind: "permission", id: "p", toolName: "bash", description: "", level: "", agentId: null, decision: null, always: false } as unknown as TurnItem;
  assert.equal(doingOf(thread(turn([tool("a", "bash", { command: "rm x" }), ask]))).kind, "wait");
});

test("最后一句：去掉代码块和记号，刚起头的先看上一句", () => {
  assert.equal(lastLine("先看 **这里**。\n```ts\nlet a = 1;\n```\n原来是漏了数量！"), "原来是漏了数量！");
  assert.equal(lastLine("总价算错了。现在"), "总价算错了。");
  assert.equal(lastLine(""), "");
});

test("正在想的那一句：要整话，参数和碎片不拿出来", () => {
  assert.equal(thoughtLine("先看看结算页的代码。\n- text \"斜着走\" pos \"center upper\" fontSize 42"), "先看看结算页的代码。");
  assert.equal(thoughtLine("The hint says two labels overlap, so move the first one up.\nLet's run"), "The hint says two labels overlap, so move the first one up.");
  assert.equal(thoughtLine("- b1 → left [520, 470]\n- b2 [540,300]"), "");
  assert.equal(thoughtLine("1. 先找到算总价的地方\n2. 再看"), "先找到算总价的地方");
  assert.equal(thoughtLine("这个函数还有三个地方在用，得一起改"), "这个函数还有三个地方在用，得一起改");
});

test("谁是谁：同一个会话永远是同一个人，同一种预设的几个分得清", () => {
  const s = { preset: "编码", presetId: "code", lineage: null };
  assert.equal(personOf(s, "local\na"), personOf(s, "local\na"), "同一个对象：组件按引用认换没换人");
  const looks = new Set(["a", "b", "c", "d", "e", "f"].map((k) => JSON.stringify(personOf(s, k).look)));
  assert.ok(looks.size >= 5, `六个编码会话只有 ${looks.size} 种样子`);
  assert.equal(sessionPerson("守望", "warden", null, "k").role, "police");
  assert.equal(sessionPerson("日常", "minimal", null, "k").role, "host");
  assert.equal(sessionPerson("日常", null, { by: "model" }, "k").look.size, 0.8, "模型派出来的矮一截");
  assert.equal(agentPerson("explore", "s/1").role, "student");
  assert.equal(agentPerson("explore", "s/1"), agentPerson("explore", "s/1"));
});
