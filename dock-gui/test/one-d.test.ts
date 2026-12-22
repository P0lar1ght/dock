import assert from "node:assert/strict";
import { test } from "node:test";
import type { CallChanges, PendingItem, TurnFileCall, TurnFileChange, TurnItem } from "dock-core";

import { grepHits, itemForPermission, parseTests, readRows, readWindow, resultLine, shortNames, shortResult, targetOf, termLines, verbOf, type ToolItem } from "../src/features/spatial-workspace/one-d/acts.ts";
import { evidenceOf } from "../src/features/spatial-workspace/one-d/evidence.ts";
import { CARD_GAP, placeCards, stageLayout } from "../src/features/spatial-workspace/one-d/place.ts";
import { gitMoveText, viaText } from "../src/features/turn-changes/words.ts";

let seq = 0;
function tool(name: string, args: Record<string, unknown>, output = "", status: ToolItem["status"] = "completed"): ToolItem {
  return { kind: "tool", id: `c${++seq}`, name, arguments: args, output, status, startedAt: 0, endedAt: status === "running" ? null : 1, images: [] };
}

test("动作：动词和对象", () => {
  assert.deepEqual([verbOf(tool("grep", { pattern: "placeCards" })), targetOf(tool("grep", { pattern: "placeCards" })).text], ["搜", "placeCards"]);
  assert.deepEqual([verbOf(tool("read_file", { target_file: "/p/src/layout.ts" })), targetOf(tool("read_file", { target_file: "/p/src/layout.ts" })).text], ["读", "layout.ts"]);
  assert.equal(verbOf(tool("bash", { command: "cd gui && npm test" })), "跑测试");
  assert.equal(verbOf(tool("bash", { command: "cargo nextest run -p x" })), "跑测试");
  assert.equal(verbOf(tool("bash", { command: "git status" })), "跑");
  assert.equal(targetOf(tool("bash", { command: "npm test", description: "跑测试" })).text, "npm test", "说明就是动词：不说两遍");
  const said = targetOf(tool("bash", { command: "git status -sb", description: "看工作区" }));
  assert.deepEqual([said.text, said.mono, said.title], ["看工作区", false, "git status -sb"]);
  // 按需工具经 use_tool 调：认里面那颗。
  assert.equal(verbOf(tool("use_tool", { tool_name: "web_fetch", tool_input: { url: "https://www.a.dev/x/" } })), "上网看");
  assert.equal(targetOf(tool("use_tool", { tool_name: "web_fetch", tool_input: { url: "https://www.a.dev/x/" } })).text, "a.dev/x");
  assert.equal(verbOf(tool("some_plugin_tool", {})), null);
});

test("问你的、请你接手的：说人话，结果只露你怎么答的", () => {
  const ask = tool("ask_user_question", { questions: [{ question: "用哪种布局？" }] }, 'User has answered your questions: "用哪种布局？"="横排". You can now continue with the user\'s answers in mind.');
  assert.deepEqual([verbOf(ask), targetOf(ask).text, resultLine(ask)], ["问你", "用哪种布局？", "横排"]);
  assert.equal(resultLine(tool("ask_user_question", {}, "User declined to answer the questions.")), "没回答");
  const hand = tool("handoff_to_user", { reason: "登录" }, "用户说已经在浏览器面板里完成：登录。先看一眼页面（snapshot）确认状态，再继续。");
  assert.deepEqual([verbOf(hand), targetOf(hand).text, resultLine(hand)], ["请你接手", "登录", "做完了"]);
  assert.equal(resultLine(tool("handoff_to_user", { reason: "登录" }, "用户没有完成：登录。不要再自己试这一步。")), "没做完");
});

test("结果一句话", () => {
  const hits = "src/layout.ts:110:export function placeCards(\nsrc/layout.ts:154:placeCards(a)\nsrc/W.tsx-9-ctx\nsrc/W.tsx:10:placeCards,\n";
  assert.equal(grepHits(hits).length, 3);
  assert.equal(resultLine(tool("grep", { pattern: "placeCards" }, hits)), "layout.ts 2 处 · W.tsx 1 处");
  assert.equal(resultLine(tool("grep", { pattern: "x" }, "No matches found in src")), "没搜到");
  assert.equal(resultLine(tool("grep", { pattern: "x", output_mode: "files_with_matches" }, "src/a.ts\nsrc/b.ts\n")), "2 个文件");
  assert.equal(resultLine(tool("read_file", { target_file: "a.ts", offset: 9 }, "9→a\n10→b\nc\n")), "第 9–11 行");
  assert.equal(resultLine(tool("search_replace", { target_file: "a.ts", old_string: "a\nb", new_string: "a\nc\nd" })), "+2 −1");
  assert.equal(resultLine(tool("write_file", { target_file: "a.ts", contents: "a\nb\n" })), "+2 行");
  assert.equal(resultLine(tool("bash", { command: "ls" }, "a\nb\n")), "b");
  assert.equal(resultLine(tool("bash", { command: "false" }, "exit 1", "failed")), "没成");
  assert.equal(resultLine(tool("read_file", { target_file: "a" }, "Error: 没有这个文件", "failed")), "没有这个文件");
  assert.equal(resultLine(tool("bash", { command: "rm x" }, "", "denied")), "没让它做");
});

test("卡片右上角：命中好几个文件时只报总数", () => {
  const two = tool("grep", { pattern: "x" }, "a.ts:1:x\na.ts:2:x\nb.ts:1:x");
  assert.equal(shortResult(two), "3 处");
  assert.equal(resultLine(two), "a.ts 2 处 · b.ts 1 处");
  assert.equal(shortResult(tool("read_file", { target_file: "a" }, "1→x\ny")), "2 行");
});

test("读文件：行号顺着数，露出和刚才搜的有关的那一段", () => {
  const rows = readRows(["1→a0", ...Array.from({ length: 28 }, (_, i) => `a${i + 1}`)].join("\n"), 1);
  assert.deepEqual([rows.length, rows[28].n], [29, 29]);
  const win = readWindow(rows, /^a20$/, 8);
  assert.deepEqual([win.rows[0].n, win.rows.length, [...win.hot]], [19, 8, [21]]);
  assert.equal(readWindow(rows, null, 8).rows[0].n, 1);
  assert.equal(readWindow(rows, /a28/, 8).rows[0].n, 22, "靠近结尾也露满");
});

test("终端：去颜色码，回车重画的行只留最后一次", () => {
  assert.deepEqual(termLines("\u001b[32mok\u001b[0m\n 1/3\r 2/3\r 3/3\n"), ["ok", " 3/3", ""]);
});

test("认测试：node、cargo、nextest、pytest、vitest；跑到一半也认", () => {
  const node = "✔ 一 (0.2ms)\n✖ 二 (1ms)\nℹ tests 2\nℹ pass 1\nℹ fail 1\n✖ failing tests:\n✖ 二 (1ms)\n";
  assert.deepEqual(parseTests(node), { cases: [{ ok: true, name: "一" }, { ok: false, name: "二" }], pass: 1, fail: 1, done: true });
  const half = parseTests("✔ 一 (0.2ms)\n✔ 二 (1ms)\n");
  assert.deepEqual([half?.pass, half?.done], [2, false]);
  const cargo = parseTests("test a::b ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored\ntest c ... FAILED\ntest result: FAILED. 4 passed; 1 failed; 0 ignored\n");
  assert.deepEqual([cargo?.pass, cargo?.fail, cargo?.cases.length], [5, 1, 2]);
  const nextest = parseTests("        PASS [   0.011s] dock-spine session::a\n     Summary [  11.750s] 1679 tests run: 1679 passed, 10 skipped\n");
  assert.deepEqual([nextest?.pass, nextest?.fail], [1679, 0]);
  assert.equal(parseTests("===== 1 failed, 3 passed in 0.12s =====")?.fail, 1);
  assert.equal(parseTests(" Tests  1 failed | 7 passed (8)")?.pass, 7);
  assert.equal(parseTests("hello\nworld\n"), null);
});

test("等批准的是哪次调用", () => {
  const ask = (toolName: string, summary: string, agentId: string | null = null): PendingItem => ({ kind: "permission", id: "p", toolName, summary, agentId, decision: null, always: false });
  const a = tool("bash", { command: "rm a" }, "", "running");
  const b = tool("bash", { command: "rm b\nrm c" }, "", "running");
  const done = tool("bash", { command: "rm b" });
  const items: TurnItem[] = [done, a, b];
  assert.equal(itemForPermission(items, ask("bash", "$ rm b rm c\n删两个")), b.id);
  assert.equal(itemForPermission([done, a], ask("bash", "$ 别的")), a.id, "只有一条在跑就是它");
  assert.equal(itemForPermission(items, ask("bash", "$ 对不上")), null);
  assert.equal(itemForPermission(items, ask("bash", "$ rm a", "agent-1")), null, "子代理的不认");
  assert.equal(itemForPermission(items, ask("write_file", "write_file {…}")), null);
});

test("依据：句子只按字面对，最后一次测试才算数", () => {
  const read = tool("read_file", { target_file: "/p/src/layout.ts" }, "1→x");
  const edit = tool("search_replace", { target_file: "/p/src/layout.ts", old_string: "a", new_string: "b" });
  const bad = tool("bash", { command: "npm test" }, "ℹ pass 14\nℹ fail 1\n", "failed");
  const good = tool("bash", { command: "npm test" }, "ℹ pass 15\nℹ fail 0\n");
  const text = "改好了 layout.ts。测试 15 个全过。真窗口里没试过，要你看一眼。别的文件没改。";
  const got = evidenceOf(text, [read, edit, bad, good]);
  assert.deepEqual(got.map((e) => [e.item?.id ?? null, text.slice(e.start, e.end)]), [
    [edit.id, "layout.ts"],
    [good.id, "测试 15 个全过。"],
    [null, "真窗口里没试过"],
  ]);
  assert.deepEqual(evidenceOf("看了 mylayout.ts 和 layout.tsx", [read]), [], "整个词才算");
  assert.deepEqual(evidenceOf("没改别的，都没问题。", [edit]), []);
  // 路径写成相对项目的那一截也认（最常见的写法）；目录对不上的不认。
  const rel = "改了 `one/src/layout.ts` 和 `src/layout.ts`";
  const deep = tool("search_replace", { file_path: "/p/one/src/layout.ts", old_string: "a", new_string: "b" }, "ok");
  assert.deepEqual(evidenceOf(rel, [deep]).map((e) => rel.slice(e.start, e.end)), ["one/src/layout.ts"]);
  assert.deepEqual(evidenceOf("改了 other/layout.ts", [deep]), []);
  // 改的那次没成：配的是那次失败，不是「读过」；后来改成了就配改成的。
  const miss = tool("search_replace", { file_path: "/p/src/layout.ts", old_string: "a", new_string: "b" }, "Error: 没找到", "failed");
  assert.equal(evidenceOf("改好了 layout.ts。", [read, miss])[0].item?.id, miss.id);
  assert.equal(evidenceOf("改好了 layout.ts。", [read, miss, edit, miss])[0].item?.id, edit.id);
  assert.deepEqual(evidenceOf("", [edit]), []);
  // 一句话里好几件事：各标各的那一段。
  const rows = tool("write_file", { file_path: "/p/rows.ts", contents: "a" });
  const many = "`rows.ts` 是新加的，`src/layout.ts` 改了一行。测试 15 个全过，真机没有验证过。\n没测的\n";
  assert.deepEqual(evidenceOf(many, [edit, rows, good]).map((e) => [e.item?.id ?? null, many.slice(e.start, e.end)]), [
    [rows.id, "rows.ts"],
    [edit.id, "src/layout.ts"],
    [good.id, "测试 15 个全过"],
    [null, "真机没有验证过。"],
  ]);
});

/** 一次调用改了的文件，照 Dock 报来的样子。 */
function touched(itemId: string, toolName: string, via: TurnFileCall["via"], ...files: [path: string, added: number, removed: number, status?: TurnFileChange["status"]][]): TurnFileChange[] {
  return files.map(([path, added, removed, status = "modified"]) => ({
    path, absPath: `/p/${path}`, status, added, removed, skipped: null, renamedFrom: null, unsure: false,
    calls: [{ itemId, toolName, via, agentId: null, added, removed }],
  }));
}
const callChanges = (files: TurnFileChange[], git: CallChanges["git"] = []): CallChanges => ({
  files: files.map((file) => ({ file, added: file.added, removed: file.removed })),
  added: files.reduce((n, f) => n + f.added, 0),
  removed: files.reduce((n, f) => n + f.removed, 0),
  git,
});

test("文件名：重名的往前带一级，带到分得开", () => {
  assert.deepEqual(shortNames(["src/layout.ts", "test/spatial-layout.test.ts"]), ["layout.ts", "spatial-layout.test.ts"]);
  assert.deepEqual(shortNames(["a/src/mod.rs", "b/src/mod.rs", "README.md"]), ["a/src/mod.rs", "b/src/mod.rs", "README.md"]);
  assert.deepEqual(shortNames(["mod.rs", "b/mod.rs"]), ["mod.rs", "b/mod.rs"]);
});

test("结果一句话：改了几行听 Dock 的，命令动了文件报文件", () => {
  const edit = tool("search_replace", { file_path: "/p/a.ts", old_string: "a", new_string: "b", replace_all: true });
  assert.equal(resultLine(edit, callChanges(touched(edit.id, "search_replace", "edit", ["a.ts", 5, 5]))), "+5 −5");
  const sed = tool("bash", { command: "npx prettier -w ." }, "done in 1s");
  assert.equal(resultLine(sed), "done in 1s", "没动文件的照旧");
  assert.equal(resultLine(sed, callChanges(touched(sed.id, "bash", "command", ["a.ts", 1, 1], ["b.ts", 2, 0]))), "动了 2 个文件");
});

test("改动卡：不是编辑工具改的，说一声谁改的", () => {
  const [byEdit] = touched("1", "search_replace", "edit", ["a.ts", 1, 0]);
  const [bySed] = touched("2", "bash", "command", ["a.ts", 1, 0]);
  const [byJob] = touched("3", "bash", "background", ["a.ts", 1, 0]);
  const [byPlugin] = touched("4", "mcp_figma__export", "command", ["a.ts", 1, 0]);
  assert.deepEqual([byEdit, bySed, byJob, byPlugin].map(viaText), ["", "命令改的", "后台任务改的", "figma · export 改的"]);
  assert.equal(viaText({ ...bySed, calls: [...bySed.calls, ...byEdit.calls] }), "", "编辑工具也改过就不说");
  assert.equal(viaText({ ...bySed, calls: [] }), "", "旧记录没有这一项");
  assert.equal(viaText({ ...byEdit, unsure: true }), "可能是别的会话改的");
  assert.equal(gitMoveText({ itemId: "5", op: "checkout", files: 12, dir: null }), "git 切换分支，换了 12 个文件");
  assert.equal(gitMoveText({ itemId: "5", op: "pull", files: 3, dir: "libs/core" }), "git 拉取，换了 3 个文件（在 libs/core）");
  assert.equal(gitMoveText({ itemId: "5", op: "clone", files: 40, dir: "vendor/x" }), "克隆了 vendor/x（40 个文件）");
});

test("依据：命令改的文件，说到它就指那条命令", () => {
  const edit = tool("search_replace", { file_path: "/p/src/layout.ts", old_string: "a", new_string: "b" });
  const sed = tool("bash", { command: "sed -i '' s/272/280/ src/*.ts" });
  const check = tool("bash", { command: "npm test" }, "# pass 8\n# fail 0\n");
  const by = (id: string) => (id === sed.id ? ["src/layout.ts", "src/workspace.ts"] : id === check.id ? ["report.xml"] : []);
  const text = "改了 `layout.ts`，`src/workspace.ts` 的宽度也换了。测试 8 个全过。";
  assert.deepEqual(
    evidenceOf(text, [edit, sed, check], by).map((e) => [e.item?.id, text.slice(e.start, e.end)]),
    [[edit.id, "layout.ts"], [sed.id, "src/workspace.ts"], [check.id, "测试 8 个全过。"]],
    "编辑工具改过的先认编辑；命令还改了别的就指别的",
  );
  assert.deepEqual(evidenceOf("workspace.ts 改好了。", [sed]), [], "没报来改了什么就不猜");
});

test("排卡：对着自己那一行，挤了就错开，最后那张不掉出底边", () => {
  const { at } = placeCards([{ id: "a", want: 0, h: 34 }, { id: "b", want: 40, h: 34 }], 500);
  assert.deepEqual([at.get("a"), at.get("b")], [0, 42]);
  // 最后一张大卡：往上长，把前面的往上让。
  const { at: big } = placeCards([{ id: "a", want: 300, h: 34 }, { id: "b", want: 344, h: 34 }, { id: "c", want: 388, h: 200 }], 480);
  assert.deepEqual([big.get("c"), big.get("b"), big.get("a")], [280, 238, 196]);
  // 一屏塞不下：保住先后、不重叠。
  const { at: over } = placeCards([{ id: "a", want: 0, h: 300 }, { id: "b", want: 10, h: 300 }], 400);
  assert.deepEqual([over.get("a"), over.get("b")], [0, 300 + CARD_GAP]);
  // 底下多出来很多：前面的最多让 200，其余靠内容在底下多留一截。
  const rows = Array.from({ length: 6 }, (_, i) => ({ id: `r${i}`, want: 400 + i * 40, h: 32 }));
  const far = placeCards([...rows, { id: "big", want: 640, h: 460 }], 700);
  assert.deepEqual([far.extra, far.at.get("r0"), far.at.get("big")], [200, 200, 440]);
});

test("布局：宽 / 中 / 窄三档，正文列不变宽，卡片不出右边", () => {
  for (const w of [1100, 1160, 1280, 1330, 1440, 1920, 2560]) {
    const l = stageLayout(w);
    assert.ok(l.col.x + l.col.w + l.card.gap + l.card.w <= w - 20, `${w}`);
    assert.ok(l.col.x >= 0 && l.col.w >= 400, `${w}`);
  }
  assert.equal(stageLayout(1440).todo, "sheet");
  assert.equal(stageLayout(1200).todo, "chip");
  assert.deepEqual([stageLayout(1000).mode, stageLayout(800).mode, stageLayout(500).mode], ["cards", "inline", "inline"]);
});
