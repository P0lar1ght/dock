// Spatial 工位：从调用参数认动作（moves.ts）、一轮此刻演哪一幕（now.ts）。
import assert from "node:assert/strict";
import { test } from "node:test";
import type { ThreadState, Turn, TurnItem } from "dock-core";
import { deskMoves, look, nothing, say, scriptMoves, site, webMoves } from "../src/features/spatial-workspace/station/moves.ts";
import { changedAt, GRID } from "../src/features/spatial-workspace/station/watch.ts";
import { finishedLabel } from "../src/dock/todos.ts";
import { gist, keyLines, nowOf, resultOf } from "../src/features/spatial-workspace/station/now.ts";

const s = (c: string) => scriptMoves(c).map(say);
test("脚本：打开、填、点、按键，名字从定位里来", () => {
  assert.deepEqual(s("await page.goto('https://www.12306.cn/x?a=1');\nawait page.getByLabel('到达地').fill('上海');\nawait page.getByRole('button', { name: '查询' }).first().click();\nawait page.keyboard.press('Enter');"), ["打开 12306.cn", "填「上海」", "点「查询」", "按 ↩"]);
});
test("变量、正则、has-text、querySelector", () => {
  assert.deepEqual(s("const btn = page.getByRole('button', { name: /^登录|注册$/ });\nawait btn.click(); await page.locator('a:has-text(\"下一页\")').click(); document.querySelector('[aria-label=\"关闭\"]').click()"), ["点「登录」", "点「下一页」", "点「关闭」"]);
});
test("密码不露；注释里的不算；循环里的说一个个来", () => {
  assert.deepEqual(s("// await page.getByText('假的').click()\nawait page.getByLabel('密码').fill('hunter2')"), ["填「••••••」"]);
  assert.deepEqual(s("for (const r of rows) { await r.getByText('删除').click(); }"), ["点「删除」，一个个来"]);
});
test("只读、只看；没认出名字就不编", () => {
  assert.deepEqual(s("return await snapshot('main')"), ["读读上面写了什么"]); assert.deepEqual(s("await page.locator('.x > div').nth(3).click()"), ["点一下"]); assert.deepEqual(s("return document.title"), ["看一眼画面"]);
  assert.deepEqual(s("console.log('x'); const a = [1].map((x) => x)"), ["看一眼画面"]);
});
test("桌面：元素编号查名字，坐标按截图大小折算，出界的不要", () => {
  const seen = look('window_id=1 size=460x816\n- [0] AXWindow "计算器" [id=main]\n - [4] AXButton (除) [id=Divide]\n - [13] AXButton (1) [id=One]', nothing());
  assert.equal(seen.window, "计算器"); assert.deepEqual(deskMoves("click", { element_token: "s0000032a:13" }, seen).map(say), ["点「1」"]);
  assert.deepEqual(deskMoves("click", { x: 230, y: 408 }, seen)[0].at, [0.5, 0.5]); assert.equal(deskMoves("click", { x: 1276, y: 781 }, seen)[0].at, null);
  assert.deepEqual(deskMoves("run_steps", { steps: [{ tool: "type_text", args: { text: "你好" } }, { tool: "hotkey", args: { keys: ["cmd", "s"] } }] }, seen).map(say), ["填「你好」", "按 ⌘ S"]);
});
test("浏览器快照的 ref；网址", () => {
  const seen = look('- button "提交订单" [ref=e12]', nothing()); assert.deepEqual(webMoves("browser_click", { ref: "e12" }, seen).map(say), ["点「提交订单」"]);
  assert.equal(site("http://localhost:8124/demo-scene.html"), "demo-scene.html"); assert.equal(site("https://www.github.com/a/b"), "github.com");
});

// ---- 此刻演哪一幕 ----

let n = 0;
const tool = (name: string, args: Record<string, unknown>, o: Partial<Extract<TurnItem, { kind: "tool" }>> = {}): TurnItem => ({ kind: "tool", id: `c${n++}`, name, arguments: args, output: "", status: "completed", startedAt: 1000 * n, endedAt: 1000 * n + 400, images: [], ...o });
const running = (name: string, args: Record<string, unknown>, o = {}) => tool(name, args, { status: "running", endedAt: null, ...o });
const turn = (...items: TurnItem[]): Turn => ({ id: "t1", status: "running", error: null, startedAt: 0, endedAt: null, items });
const mcp = (name: string, input: Record<string, unknown>, o = {}) => tool("use_tool", { tool_name: name, tool_input: input }, o);

test("改文件：写着的时候给最后几行，写完给最说明问题的一两行", () => {
  const args = { file_path: "/p/src/auth.ts", old_string: "  return refresh(token);", new_string: "  // 最多三次\n  if (attempt >= 3) throw e;\n  return refresh(token, attempt + 1);" };
  const live = nowOf(turn(), [running("search_replace", args) as never]).scene!;
  assert.equal(live.kind, "edit");
  assert.equal(live.open, true);
  assert.equal(live.right, "写到第 3 行");
  assert.ok(live.live.length > 0);
  const done = nowOf(turn(tool("search_replace", args))).scene!;
  assert.equal(done.cap, "改 auth.ts");
  assert.equal(done.old, "return refresh(token);");
  assert.equal(done.fresh[0], "if (attempt >= 3) throw e;");
  assert.match(done.right, /^\+\d/);
});
test("参数写完、开始、跑完：同一次调用一直是同一幕", () => {
  const args = { command: "npm test", description: "Run tests" };
  const w = running("bash", { command: "x".repeat(200) }, { id: "same" });
  const a = nowOf(turn(), [w as never]).scene!;
  const b = nowOf(turn(running("bash", args, { id: "same" }))).scene!;
  const c = nowOf(turn(tool("bash", args, { id: "same" }))).scene!;
  assert.equal(b.key, c.key);
  assert.equal(a.key.split(":")[0], b.key.split(":")[0]);
});
test("跑着的命令：用推过来的输出，最后一行和测试数都是活的", () => {
  const it = running("bash", { command: "node --test", description: "Run tests" }, { id: "run1" });
  const s = nowOf(turn(it), [], (id) => (id === "run1" ? "✔ 第一条 (1ms)\n✔ 第二条 (2ms)\n" : null)).scene!;
  assert.equal(s.cap, "跑测试");
  assert.equal(s.open, true);
  assert.equal(s.tests?.pass, 2);
  assert.match(s.text, /第二条/);
});
test("命令说人话：中文说明优先，认得的命令有说法，写给模型的话不露", () => {
  const cap = (command: string, description = "", output = "") => nowOf(turn(tool("bash", { command, description }, { output }))).scene!;
  assert.equal(cap("npx tsc --noEmit", "Typecheck").cap, "查一遍类型");
  assert.equal(cap("npx tsc --noEmit", "看看类型对不对").cap, "看看类型对不对");
  assert.equal(cap("curl -s http://localhost:1431/x").cap, "连一下 localhost:1431");
  assert.equal(cap("python3 -m http.server 8124", "", "[Command moved to background]\n\njob_id: job-1").text, "放到后台跑着，不等它");
});
test("一起看的几个文件叠成一摞", () => {
  const t = turn(...["a.ts", "b.ts", "c.ts"].map((f) => tool("read_file", { target_file: `/p/${f}` }, { startedAt: 1000, endedAt: 1100, output: "1→const a = 1;" })));
  const s = nowOf(t).scene!;
  assert.equal(s.cap, "一起看 3 个文件");
  assert.deepEqual(s.names, ["a.ts", "b.ts", "c.ts"]);
});
test("没有思考文字：不出错，idle 时留着上一幕和线索", () => {
  assert.equal(nowOf(turn()).scene, null);
  const now = nowOf(turn(tool("bash", { command: "ls" }, { output: "a\nb" })));
  assert.equal(now.idle, true);
  assert.equal(now.scene?.open, false);
});
test("桌面：按元素编号说出按钮名，坐标落到画面上；空步骤表当看了一眼", () => {
  const seen = mcp("mcp_cua-driver__get_window_state", { pid: 1 }, { output: 'size=460x816\n- [0] AXWindow "计算器" [id=main]\n - [13] AXButton (1) [id=One]', images: [{ index: 0, mimeType: "image/png", width: 460, height: 816 } as never] });
  const a = nowOf(turn(seen, mcp("mcp_cua-driver__click", { element_token: "s1:13" }))).scene!;
  assert.equal(a.kind, "desk");
  assert.equal(a.cap, "点「1」");
  assert.equal(a.place, "计算器");
  assert.equal(a.shot?.width, 460);
  assert.deepEqual(nowOf(turn(seen, mcp("mcp_cua-driver__click", { x: 230, y: 408 }))).scene!.moves[0].at, [0.5, 0.5]);
  assert.equal(nowOf(turn(mcp("mcp_cua-driver__run_steps", { steps: [] }))).scene!.cap, "看一眼画面");
});
test("画面哪块在变：小块变了给中心，没变、噪点、整页换了都不给", () => {
  const a = new Float32Array(GRID.w * GRID.h).fill(200);
  const paint = (x0: number, y0: number, w: number, h: number, v: number) => {
    const b = Float32Array.from(a);
    for (let y = y0; y < y0 + h; y++) for (let x = x0; x < x0 + w; x++) b[y * GRID.w + x] = v;
    return b;
  };
  assert.equal(changedAt(a, a), null);
  assert.equal(changedAt(a, paint(0, 0, GRID.w, GRID.h, 190)), null);
  assert.equal(changedAt(a, paint(0, 0, GRID.w, GRID.h, 20)), null);
  assert.deepEqual(changedAt(a, paint(36, 8, 4, 2, 60)), [38 / GRID.w, 9 / GRID.h]);
});
test("脚印：同一类并起来，跑着的那步不算，没成的标出来", () => {
  const t = turn(tool("read_file", { target_file: "/p/a.ts" }), tool("read_file", { target_file: "/p/b.ts" }), tool("search_replace", { file_path: "/p/a.ts", old_string: "a", new_string: "b" }), tool("bash", { command: "npm test" }, { status: "failed" }), running("read_file", { target_file: "/p/c.ts" }));
  const { runs, before } = nowOf(t);
  assert.deepEqual(runs.map((r) => [r.kind, r.n, r.bad]), [["look", 2, false], ["edit", 1, false], ["run", 1, true]]);
  assert.equal(before, 0);
});
test("成果单：回复头一句 + 改了哪几个文件；还在跑的没有", () => {
  const done = { ...turn(tool("search_replace", { file_path: "/p/a.ts", old_string: "a", new_string: "b" }), { kind: "text", id: "x", text: "**改好了。**\n\n细节如下" } as TurnItem), status: "completed", endedAt: 9000 } as Turn;
  const r = resultOf({ turns: [done] } as unknown as ThreadState)!;
  assert.equal(r.text, "改好了。");
  assert.deepEqual(r.files, ["a.ts"]);
  assert.equal(resultOf({ turns: [turn()] } as unknown as ThreadState), null);
  assert.equal(gist("结果如下：\n- 甲\n- 乙"), "结果如下：甲；乙");
});
test("挑行：跳过注释和网页开头，长行只留变了的那截", () => {
  assert.deepEqual(keyLines({ old: [], fresh: ["<!DOCTYPE html>", "<html>", "// 说明", "const speed = 3;"], rest: [] }).fresh, ["const speed = 3;"]);
  const k = keyLines({ old: ["mesh(scene, new THREE.SphereGeometry(.028, 10, 8))"], fresh: ["mesh(scene, new THREE.SphereGeometry(.034, 10, 8))"], rest: [] });
  assert.match(k.old, /^…/);
  assert.match(k.fresh[0], /034/);
});

test("做完的清单收成一句；还有没关的（含等你的）不收", () => {
  const list = (...status: string[]) => finishedLabel(status.map((s) => ({ status: s }) as never));
  assert.equal(list("completed", "completed"), "2/2 做完");
  assert.equal(list("completed", "cancelled", "completed"), "2/3 做完 · 1 项取消");
  assert.equal(list("cancelled", "cancelled"), "2 项都取消了");
  for (const open of ["pending", "in_progress", "awaiting_user"]) assert.equal(list("completed", open), null);
  assert.equal(list(), null);
});
