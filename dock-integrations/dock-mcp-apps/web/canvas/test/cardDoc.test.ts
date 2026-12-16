import assert from "node:assert/strict";
import { test } from "node:test";

import { buildDoc, fileName, fixPrompt, fromCard, libNames, scriptJson } from "../src/cardDoc.ts";
import { livePlan } from "../src/live.ts";

const PAGE = "<!doctype html>\n<html>\n<head>\n<title>t</title>\n</head>\n<body><script src=\"dock:lib/chart.js\"></script>\n<script>boom()</script></body>\n</html>";

test("bridge goes on the <head> line without adding lines, so error line numbers match vN.html", () => {
  const doc = buildDoc(PAGE, { n: 1 }, new Map([["chart.js", "data:text/javascript;base64,AAAA"]]));
  assert.equal(doc.split("\n").length, PAGE.split("\n").length, "行数不变");
  assert.match(doc.split("\n")[2], /^<head><script>\(function\(\)\{var P=window\.parent/);
  assert.ok(doc.includes('src="data:text/javascript;base64,AAAA"'), "dock:lib/chart.js 换成内联的库");
  assert.ok(doc.includes('data:{"n":1}'), "数据写在桥里");
  // 没有 <head>：放在 <html> 后；连 <html> 都没有：放在最前。
  assert.ok(buildDoc("<html><body>x</body></html>", null, new Map()).startsWith("<html><script>"));
  assert.ok(buildDoc("<p>x</p>", null, new Map()).startsWith("<script>"));
  // 不认识的库原样留着。
  assert.ok(buildDoc('<script src="dock:lib/nope.js"></script>', null, new Map()).includes("dock:lib/nope.js"));
  assert.deepEqual(libNames(PAGE), ["chart.js"]);
});

test("data embedded in the bridge cannot close the script tag", () => {
  const json = scriptJson({ s: "</script><script>alert(1)</script>", t: "a b" });
  assert.ok(!json.includes("</script>"));
  assert.ok(!json.includes(" "));
  assert.deepEqual(JSON.parse(json), { s: "</script><script>alert(1)</script>", t: "a b" });
});

test("the shell only accepts the four bridge messages from a card", () => {
  assert.deepEqual(fromCard({ __dock: 1, type: "ready" }), { type: "ready" });
  assert.deepEqual(fromCard({ __dock: 1, type: "setData", data: { a: 1 } }), { type: "setData", data: { a: 1 } });
  assert.deepEqual(fromCard({ __dock: 1, type: "send", text: "hi" }), { type: "send", text: "hi" });
  assert.deepEqual(fromCard({ __dock: 1, type: "error", message: "x", line: 3, col: "y" }), { type: "error", message: "x", line: 3, col: null });
  assert.ok((fromCard({ __dock: 1, type: "error", message: "Script error." }) as { message: string }).message.includes("没给细节"));
  // 没有标记、空话、别的类型（比如冒充 JSON-RPC 调工具）一律丢掉。
  assert.equal(fromCard({ type: "ready" }), null);
  assert.equal(fromCard({ __dock: 1, type: "send", text: "  " }), null);
  assert.equal(fromCard({ __dock: 1, jsonrpc: "2.0", method: "tools/call", type: "call" }), null);
  assert.equal(fromCard({ jsonrpc: "2.0", id: 1, method: "ui/message" }), null);
  assert.equal(fromCard("ready"), null);
});

test("fix prompt names the card, the version and the line", () => {
  const text = fixPrompt("销售", "sales", { version: 3, message: "TypeError: x", line: 12 });
  assert.ok(text.includes("sales") && text.includes("v3.html 第 12 行") && text.includes("canvas_html"));
  assert.equal(fileName('a/b:"c"'), "a b c.html");
});

test("a streaming canvas_html call draws a placeholder card, an edit points at the existing one", () => {
  const fresh = livePlan({ title: "季度看板", html: "<!doctype html><p>…" }, false, []);
  assert.equal(fresh.skeletons.length, 1);
  assert.equal(fresh.skeletons[0].width, 720);
  assert.ok(String(fresh.skeletons[0].label.text).includes("季度看板"));
  const existing = [{ id: "kpi", type: "embeddable", x: 0, y: 0, width: 300, height: 200, version: 1 }];
  const edit = livePlan({ id: "kpi", old_string: "a", new_string: "b" }, false, existing as never);
  assert.deepEqual(edit.targets, ["kpi"]);
  assert.equal(edit.skeletons.length, 0);
});

test("blocked resources and snapshots come back as typed messages", () => {
  assert.deepEqual(fromCard({ __dock: 1, type: "blocked", uri: "https://example.com/a.png", directive: "img-src" }), {
    type: "blocked",
    uri: "https://example.com/a.png",
    directive: "img-src",
  });
  const ok = fromCard({ __dock: 1, type: "snap", id: "s1", dataURL: "data:image/png;base64,AAAA", width: 640, height: 400 });
  assert.deepEqual(ok, { type: "snap", id: "s1", dataURL: "data:image/png;base64,AAAA", width: 640, height: 400, error: null });
  // 不是 PNG data URL（比如想塞个 javascript: 或别的地址）：当没截到。
  const bad = fromCard({ __dock: 1, type: "snap", id: "s2", dataURL: "https://evil/x.png", error: "nope" }) as { dataURL: string | null; error: string };
  assert.equal(bad.dataURL, null);
  assert.equal(bad.error, "nope");
  assert.equal(fromCard({ __dock: 1, type: "snap", dataURL: "data:image/png;base64,AAAA" }), null, "没有 id 的不收");
});

test("a streaming canvas_edit with ops points at the shapes it arranges", () => {
  const scene = [
    { id: "a", type: "rectangle", x: 0, y: 0, width: 100, height: 50, version: 1 },
    { id: "b", type: "rectangle", x: 300, y: 0, width: 100, height: 50, version: 1 },
  ];
  const plan = livePlan({ ops: [{ op: "align", ids: ["a", "b"], align: "top" }] }, true, scene as never);
  assert.deepEqual(plan.targets.sort(), ["a", "b"]);
  assert.ok(plan.status.includes("排 2 个"), plan.status);
});
