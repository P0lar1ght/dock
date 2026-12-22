import assert from "node:assert/strict";
import { test } from "node:test";

import { drawingNow, drawingOf } from "../src/dock/drawing.ts";
import { resultLine, targetOf, verbOf, type ToolItem } from "../src/features/spatial-workspace/one-d/acts.ts";

const RUN = "mcp_canvas__canvas_run_steps";
const STEPS = [
  { scene: { id: "a", backdrop: "room", title: "按下回车之后" }, say: "你敲下网址，按了回车。", do: [{ actor: "me", id: "u", label: "你" }] },
  { say: "一封小信飞向网络。", do: [{ send: { from: "u", to: "net" } }] },
  { do: [{ prop: "cloud", id: "net", label: "网络" }] },
];
const tool = (name: string, args: Record<string, unknown>, output = "", status: ToolItem["status"] = "completed"): ToolItem => ({ kind: "tool", id: "c", name, arguments: args, output, status, startedAt: 0, endedAt: status === "running" ? null : 1, images: [] });

test("分步讲：每一步说的话、换场，没话的写画了什么", () => {
  const d = drawingOf(RUN, { steps: STEPS })!;
  assert.deepEqual([d.verb, d.about], ["边画边讲", "按下回车之后"]);
  assert.deepEqual(d.steps.map((s) => [s.n, s.scene, s.say, s.things.join()]), [
    [1, "按下回车之后", "你敲下网址，按了回车。", "你"],
    [2, "", "一封小信飞向网络。", ""],
    [3, "", "", "网络"],
  ]);
  assert.equal(drawingNow(d), "网络");
});

test("参数还在往外写：缺哪样都不报错", () => {
  for (const args of [{}, { steps: null }, { steps: [null, "x", {}] }, { steps: [{ scene: "room", say: "半句" }] }]) assert.equal(drawingOf(RUN, args)!.verb, "边画边讲");
  assert.equal(drawingNow(drawingOf(RUN, { steps: [{ scene: "room", say: "半句" }] })!), "半句");
  assert.equal(drawingNow(drawingOf(RUN, {})!), "");
});

test("一次画完的：几样、叫什么；认不出的工具不管", () => {
  const d = drawingOf("mcp_canvas__canvas_edit", { add: [{ type: "rectangle", text: "网关" }, { type: "arrow" }], delete: ["a"] })!;
  assert.deepEqual([d.about, d.things], ["2 样 · 擦 1 样", ["网关"]]);
  assert.equal(drawingOf("mcp_canvas__canvas_film", { preview: true })!.verb, "看分镜");
  assert.equal(drawingOf("mcp_other__canvas_edit", {}), null);
  assert.equal(drawingOf("bash", {}), null);
});

test("1D 的那一行：动词、对象、结果都不露参数", () => {
  const it = tool("use_tool", { tool_name: RUN, tool_input: { steps: STEPS } }, "已排好 3 步……");
  assert.deepEqual([verbOf(it), targetOf(it).text, resultLine(it)], ["边画边讲", "按下回车之后", "讲了 3 步"]);
});
