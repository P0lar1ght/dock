// 「/…」归谁管（components/composerCommands.ts）。
import assert from "node:assert/strict";
import { test } from "node:test";

import { filterCommands, parseCommand, routeCommand, splitCommands } from "../src/components/composerCommands.ts";

const listed = (name: string, kind: string, more: Record<string, unknown> = {}) => ({
  name, kind, display: `/${name}`, aliases: [] as string[], description: name, takesArgs: true, surface: "gateway" as const, ...more,
});
const table = splitCommands([
  listed("timestamps", "command"),
  listed("model", "command", { aliases: ["m"] }),
  listed("goal pause", "command"),
  listed("copy", "command", { surface: "terminal" }),
  listed("screenshot", "capture", { surface: "embed" }),
  listed("code-review", "tool"),
  listed("browser", "overlay"),
  listed("dock-harness", "prompt", { description: "说明书" }),
  listed("dock", "prompt", { description: "= /dock-harness：说明书" }),
]);
const own = [{ name: "goal" }, { name: "context", aliases: ["usage"] }, { name: "browser" }];
const to = (text: string) => {
  const r = routeCommand(text, own, table);
  return r.to === "own" ? `own:${r.command.name}:${r.args}` : r.to === "terminal" ? `terminal:${r.name}` : r.to;
};

test("命令的样子：路径、单独的斜杠不算，参数可以有好几行", () => {
  assert.deepEqual(parseCommand("/goal 写完\n再测"), { name: "goal", args: "写完\n再测" });
  assert.deepEqual(parseCommand(" /Context "), { name: "context", args: "" });
  for (const text of ["/p/demo/a.md 看看", "/", "/ 空格", "goal", "看 /goal"]) assert.equal(parseCommand(text), null, text);
});

test("自己的先认，再认扩展；终端的命令不跑、只说明；都不是就当一句话发", () => {
  assert.equal(to("/goal 写完它"), "own:goal:写完它");
  assert.equal(to("/usage"), "own:context:");
  // Dock 也有同名的一条（给终端看的一段字）：走自己的，去开面板。
  assert.equal(to("/browser"), "own:browser:");
  assert.equal(to("/code-review HEAD~3"), "extension");
  assert.equal(to("/dock"), "extension");
  assert.equal(to("/timestamps"), "terminal:timestamps");
  assert.equal(to("/m"), "terminal:m");
  assert.equal(to("/copy"), "terminal:copy");
  assert.equal(to("/etc 这个目录是干嘛的"), "message");
  assert.equal(to("/p/demo/a.md"), "message");
});

test("Dock 的表：终端命令只留名字，嵌入页的不要，同一个技能的别名并成一行", () => {
  assert.deepEqual(table.extensions.map((c) => [c.name, c.aliases]), [["code-review", []], ["browser", []], ["dock-harness", ["dock"]]]);
  assert.deepEqual([...table.terminal].sort(), ["copy", "goal", "m", "model", "timestamps"]);
});

test("按敲的字筛：开头对上的在前，别名也算", () => {
  assert.deepEqual(filterCommands(own, "").map((c) => c.name), ["goal", "context", "browser"]);
  assert.deepEqual(filterCommands([{ name: "recompact" }, { name: "compact" }], "comp").map((c) => c.name), ["compact", "recompact"]);
  assert.deepEqual(filterCommands(own, "usa").map((c) => c.name), ["context"]);
});
