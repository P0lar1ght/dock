import assert from "node:assert/strict";
import { test } from "node:test";
import type { Turn, TurnItem } from "dock-core";

import { classify, parseCommand } from "../src/features/spatial-workspace/theater/command.ts";
import { compile, firstLine, pickThoughts } from "../src/features/spatial-workspace/theater/compile.ts";
import { placeOf } from "../src/features/spatial-workspace/theater/place.ts";
import { Reel } from "../src/features/spatial-workspace/theater/reel.ts";

type ToolItem = Extract<TurnItem, { kind: "tool" }>;
let seq = 0;
const tool = (name: string, args: Record<string, unknown>, output = "", more: Partial<ToolItem> = {}): ToolItem => ({ kind: "tool", id: `c${++seq}`, name, arguments: args, output, status: "completed", startedAt: 1000, endedAt: 2000, images: [], ...more });
const user = (text: string): TurnItem => ({ kind: "user", id: `u${++seq}`, text, at: 0, attachments: [] });
const said = (text: string): TurnItem => ({ kind: "text", id: `t${++seq}`, text });
const thought = (text: string, startedAt = 0, endedAt: number | null = 1000): TurnItem => ({ kind: "reasoning", id: `r${++seq}`, text, startedAt, endedAt });
const turn = (items: TurnItem[], more: Partial<Turn> = {}): Turn => ({ id: "turn", status: "completed", error: null, startedAt: 0, endedAt: 9000, items, ...more });

test("命令：一条里的几件事各归各类，铺垫不算", () => {
  assert.equal(classify("cd dock-gui"), null);
  assert.equal(classify("FOO=1 rg -n total src"), "look");
  assert.equal(classify("sed -i '' 's/a/b/' x.ts"), "edit");
  assert.equal(classify("sed -n 1,20p x.ts"), "look");
  assert.equal(classify("git -C /p commit -m x"), "commit");
  assert.equal(classify("cargo nextest run -p x"), "run");
  const { segments } = parseCommand('cd gui && npm test 2>&1 | tail -5; git add -A && git commit -m "a; b && c" && git push');
  assert.deepEqual(segments.map((s) => s.cls), ["run", "commit", "send"]);
});

test("命令：用脚本改文件，认得出改的是哪个文件、旧的新的", () => {
  const command = "python3 - <<'EOF'\np='src/cart.ts'\ns=open(p).read()\nold=\"\"\"sum += i.price\"\"\"\nnew=\"\"\"sum += i.price * i.qty\"\"\"\nopen(p,'w').write(s.replace(old,new))\nEOF";
  const [beat] = compile(turn([tool("bash", { command, description: "总价乘上数量" }), said("好了")]));
  assert.deepEqual([beat.act!.cls, beat.act!.title, beat.act!.cap, beat.act!.old, beat.act!.fresh], ["edit", "src/cart.ts", "总价乘上数量", ["sum += i.price"], ["sum += i.price * i.qty"]]);
});

test("看：接下来原样提到的行才算要紧", () => {
  const out = "src/cart.ts:1:export function total(items) {\nsrc/cart.ts:3:  for (const i of items) sum += i.price;\nsrc/page.ts:9:  render(totalLabel);";
  const beats = compile(turn([tool("grep", { pattern: "total" }, out), thought("问题在 `sum += i.price` 这一行，没有乘数量。"), said("好")]));
  const { act } = beats[0];
  assert.equal(act!.title, "找 total");
  assert.equal(act!.scan, true);
  assert.deepEqual(act!.rows.filter((r) => r.hot).map((r) => r.no), ["cart.ts:3"]);
});

test("搜：台上是标题、摘要和谁说的，不是给模型看的那段原文", () => {
  const web = 'Search results for "fts5" (source: Exa):\n1. https://sqlite.org/fts5.html\n   SQLite FTS5 · 2026-11-28\n   ## The `bm25` function\n';
  const x = 'Search results for "launch" (source: Grok):\n1. https://x.com/SpaceX/status/1\n   SpaceX @SpaceX · 2026-12-21\n   Go for propellant load.\n';
  const acts = compile(turn([tool("web_search", { query: "fts5" }, web), tool("x_search", { query: "launch" }, x), said("好")])).flatMap((b) => (b.act ? [b.act] : []));
  assert.deepEqual(acts.map((a) => [a.cls, a.title, a.rows.map((r) => [r.no, r.text])]), [
    ["web", "fts5", [["1", "SQLite FTS5"], ["", "The bm25 function"]]],
    ["web", "launch", [["@SpaceX", "Go for propellant load."]]],
  ]);
});

test("跑：测试数、没成的先露报错", () => {
  const ok = compile(turn([tool("bash", { command: "npm test" }, "ℹ pass 12\nℹ fail 0"), said("好")]))[0].act!;
  assert.deepEqual([ok.cls, ok.ok, ok.tests], ["run", true, { pass: 12, fail: 0 }]);
  const bad = compile(turn([tool("bash", { command: "npx tsc" }, "src/a.ts(3,1): error TS2322: Type 'x'\ndone", { status: "failed" }), said("糟")]))[0].act!;
  assert.equal(bad.ok, false);
  assert.match(bad.rows[0].text, /TS2322/);
});

test("提交完顺手推上去的，盖在同一个章里；开了 PR 单独一车", () => {
  const push = compile(turn([tool("bash", { command: 'git commit -m "fix: x" && git push' }), said("好")]));
  assert.deepEqual(push.filter((b) => b.act).map((b) => [b.act!.cls, b.act!.title, b.act!.pushed]), [["commit", "fix: x", true]]);
  const pr = compile(turn([tool("bash", { command: "gh pr create --title 'fix: x'" }, "https://github.com/o/r/pull/42"), said("好")]));
  assert.deepEqual([pr[0].act!.cls, pr[0].act!.title, pr[0].act!.cap], ["send", "PR #42", "fix: x"]);
});

test("一轮的头和尾：你说的话、最后写给你的话、没留下话", () => {
  assert.deepEqual(compile(turn([user("修一下"), said("我先看看"), tool("read_file", { target_file: "/p/a.ts" }, "1→x"), said("修好了")])).map((b) => b.kind), ["note", "say", "act", "tell"]);
  const failed = compile(turn([user("修一下"), tool("bash", { command: "ls" })], { status: "failed", error: "上游 500" }));
  assert.deepEqual([failed.at(-1)!.kind, failed.at(-1)!.ok, failed.at(-1)!.text], ["end", false, "上游 500"]);
});

test("思考：挑下结论的那句，代码和半截括号不要", () => {
  assert.deepEqual(pickThoughts("const a = 1;\n先看看目录结构。\n原来是这里漏了数量，每件只加了一次单价。\n（见上", 3), ["原来是这里漏了数量，每件只加了一次单价。"]);
  assert.equal(firstLine("## 结论\n\n修好了"), "结论");
});

test("片子：镜头首尾相接，连着几样没有要紧的行收成一个", () => {
  const reel = new Reel();
  const look = () => tool("read_file", { target_file: "/p/a.ts" }, "1→const nothing = 1;");
  reel.update(compile(turn([user("看看"), look(), look(), look(), said("看完了")])), -1, 9000);
  assert.deepEqual(reel.shots.map((s) => s.kind), ["note", "flip", "tell"]);
  assert.equal(reel.shots[1].acts.length, 3);
  reel.shots.forEach((s, i) => assert.equal(s.t0, i ? reel.shots[i - 1].t1 : 0));
  assert.equal(reel.pegs[0].bumps.at(-1)!.label, "3 处");
  assert.equal(reel.limit(), reel.end);
});

test("现场：没跑完停在 hold；完了接着往下，已经放过的不动", () => {
  const reel = new Reel();
  const ask = user("跑一下测试");
  const run = tool("bash", { command: "npm test" }, "", { status: "running", endedAt: null });
  const live = (items: TurnItem[]) => compile(turn(items, { status: "running", endedAt: null }), { writing: [] });
  reel.update(live([ask, run]), 0, 1500);
  const shot = reel.shots[1];
  assert.equal(shot.open, true);
  assert.equal(reel.limit(), shot.t0 + shot.hold);
  const before = reel.shots[0].t1;
  const done = { ...run, status: "completed" as const, endedAt: 5000, output: "ℹ pass 3\nℹ fail 0" };
  reel.update(live([ask, done]), reel.limit(), 5000);
  assert.equal(reel.shots[0].t1, before);
  assert.equal(reel.shots[1].t0, shot.t0);
  assert.deepEqual([reel.shots[1].open, reel.shots[1].act!.tests!.pass], [false, 3]);
  assert.ok(reel.limit() > shot.t0 + shot.hold, "出了结果就能往下放");
  assert.equal(reel.shots.at(-1)!.kind, "idle", "等模型的下一步");
});

test("现场：最后那句话后面跟着看不见的提醒，说完还是换成那张纸", () => {
  const reel = new Reel();
  const ask = user("修一下");
  const last = said("修好了，还差一种情况。");
  const hidden: TurnItem = { kind: "systemReminder", id: "s", text: "x", truncated: false, chars: 1, placement: "tail", at: 0 };
  reel.update(compile(turn([ask, last, hidden], { status: "running", endedAt: null }), { writing: [] }), 3, 2000);
  assert.deepEqual([reel.shots.at(-1)!.kind, reel.shots.at(-1)!.open], ["say", true]);
  const played = reel.limit();
  reel.update(compile(turn([ask, last, hidden])), played, 9000);
  assert.deepEqual([reel.shots.at(-1)!.kind, reel.shots.length], ["tell", 2]);
  assert.ok(reel.end > played + 1);
});

test("现场：看完才知道哪行要紧，也上得了线索墙", () => {
  const reel = new Reel();
  const look = tool("grep", { pattern: "total" }, "src/cart.ts:3:  for (const i of items) sum += i.price;");
  const live = (items: TurnItem[]) => compile(turn(items, { status: "running", endedAt: null }), { writing: [] });
  reel.update(live([look]), -1, 2000);
  assert.equal(reel.clues.length, 0);
  const at = reel.limit();
  reel.update(live([look, thought("就是 `sum += i.price` 漏了数量。", 2000, null)]), at, 3000);
  assert.deepEqual(reel.wallAt(at + 1).map((c) => c.file), ["cart.ts:3"]);
});

test("现场：思考的结束时间晚一步才来，放过的镜头也跟着改", () => {
  const reel = new Reel();
  const think = thought("先写一个大一点的文件，把数都算好。", 0, null);
  const write = tool("write_file", { file_path: "/p/a.ts", contents: "const a = 1;" }, "", { status: "running", startedAt: 300, endedAt: null });
  const live = { status: "running", endedAt: null } as const;
  reel.update(compile(turn([think], live), { writing: [write] }), -1, 300);
  assert.equal(reel.shots[0].open, false, "已经在写参数了：想完了");
  const done = { ...write, status: "completed" as const, startedAt: 4000, endedAt: 4010 };
  reel.update(compile(turn([{ ...think, endedAt: 4000 } as TurnItem, done], live), { writing: [] }), reel.limit(), 4100);
  assert.deepEqual([reel.shots[0].r0, reel.shots[0].r1], [0, 4000]);
});

test("进度条：真实时间和片子时间来回换", () => {
  const reel = new Reel();
  reel.update(compile(turn([user("看看"), thought("先看看哪里不对，再决定怎么改。", 0, 3000), tool("bash", { command: "npm test" }, "ok", { startedAt: 3000, endedAt: 8000 }), said("好")])), -1, 9000);
  for (const real of [500, 2500, 4000, 7500]) assert.ok(Math.abs(reel.realAt(reel.timeOf(real)) - real) < 1, String(real));
});

test("台面：宽窄高矮都摆得下，气泡不压着纸", () => {
  for (const [w, h] of [[1500, 740], [1100, 640], [2200, 1100], [640, 720], [480, 700], [420, 560], [900, 420]]) {
    const p = placeOf(w, h);
    const { sheet: s, talk: t } = p;
    assert.ok(Math.abs(p.W * p.k - w) < 1 && Math.abs(p.H * p.k - h) < 1, `${w}×${h} 铺满`);
    assert.ok(s.x + s.w <= p.W && s.y + s.h < p.floor && s.w > 380 && s.h > 300, `${w}×${h} 纸 ${JSON.stringify(s)}`);
    assert.ok(t.x + t.w <= s.x || t.y + t.h <= s.y, `${w}×${h} 气泡 ${JSON.stringify(t)}`);
    assert.ok(t.h > 120, `${w}×${h} 气泡够高 ${t.h}`);
  }
});
