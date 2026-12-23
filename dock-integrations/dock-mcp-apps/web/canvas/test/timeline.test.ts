import assert from "node:assert/strict";
import { test } from "node:test";

import { buildTimeline, captionPieces, cameraAt, freshRun, remapTime, resolveCamera, SENTENCE_GAP, sentences, speechSeconds, spokenLines, tokens, unspell, type El, type Materialize, type TraceStep } from "../src/timeline.ts";

/** 假的骨架转换：骨架原样当元素，带 label 的另生 `<id>-label`。 */
const materialize: Materialize = (pending) => {
  const out: El[] = [];
  for (const p of pending) {
    const { label, ...rest } = p as Record<string, unknown> & { label?: { text: string } };
    const e = { version: 1, opacity: 100, ...rest } as El;
    out.push(e);
    if (label?.text) {
      out.push({ id: `${e.id}-label`, type: "text", containerId: e.id, x: (e.x as number) + 10, y: (e.y as number) + 10, width: 40, height: 20, text: label.text, originalText: label.text, opacity: 100, version: 1 } as El);
    }
  }
  return out;
};

const rect = (id: string, x: number, y: number, extra: Record<string, unknown> = {}) => ({ type: "rectangle", id, x, y, width: 100, height: 60, ...extra });

const run: TraceStep[] = [
  {
    v: 2, runId: "r", targetRev: 3, step: 1, total: 2,
    say: "A client sends a request to the server.",
    base: { elements: [{ ...rect("old", 0, 400), version: 3 } as El], pending: [] },
    order: ["old", "client", "server", "req", "dot"],
    beats: [
      { op: "edit", at: "client", setPending: [rect("client", 0, 0, { label: { text: "Client" } })] },
      { op: "edit", at: "server", setPending: [rect("server", 500, 0)] },
      { op: "edit", setPending: [{ type: "arrow", id: "req", x: 108, y: 30, width: 384, height: 0, points: [[0, 0], [384, 0]] }] },
      { op: "send", cue: { kind: "send", arrows: ["req"], color: "#f08c00" } },
    ],
  },
  {
    v: 2, runId: "r", targetRev: 3, step: 2, total: 2, say: "The dot travels.", pause: 1,
    beats: [
      { op: "edit", enter: "none", setPending: [{ type: "ellipse", id: "dot", x: 40, y: 20, width: 20, height: 20 }] },
      { op: "move", at: "travels", target: "dot", path: [[50, 30], [550, 30]], setPending: [{ type: "ellipse", id: "dot", x: 540, y: 20, width: 20, height: 20 }] },
      { op: "edit", duration: 0.5, drop: ["old"] },
    ],
  },
];

test("tokens / sentences / speech estimate follow the server rules", () => {
  assert.deepEqual(tokens("It's the Server, 2024!"), ["it's", "the", "server", "2024"]);
  assert.deepEqual(tokens("客户端 sends"), ["客", "户", "端", "sends"]);
  assert.deepEqual(sentences("First one. Second one here! 第三句。"), ["First one.", "Second one here!", "第三句。"]);
  const zh = speechSeconds("客户端把请求发给服务器。");
  assert.ok(zh > 2.5 && zh < 4, String(zh));
});

test("elements appear on their words, labels are typed after the box, and the end matches the board", () => {
  const tl = buildTimeline(run, materialize);
  assert.equal(tl.steps.length, 2);
  const s0 = tl.steps[0];
  // 开始前：只有施工前的旧图形
  assert.deepEqual(tl.frameAt(0).elements.map((e) => e.id), ["old"]);
  // "client" 是第 2 个词：念到它之前 client 还没出现
  const atClient = s0.start + 0.01;
  assert.ok(!tl.frameAt(atClient).elements.some((e) => e.id === "client"));
  // 第 1 步结束时全都画好，标签在框之后
  const end0 = tl.frameAt(s0.end - 0.01);
  const ids = end0.elements.map((e) => e.id);
  assert.ok(["client", "client-label", "server", "req"].every((id) => ids.includes(id)), ids.join(","));
  assert.ok(ids.indexOf("client-label") === ids.indexOf("client") + 1, "标签紧跟它的框（图层）");
  // 画到一半：几何一直是终态，画了几成在 live 里，只增不减；笔在这段时间里真的在画它
  const drawn: number[] = [];
  for (let t = s0.start; t < s0.end; t += 0.02) {
    const f = tl.frameAt(t);
    const c = f.elements.find((e) => e.id === "client");
    if (!c) continue;
    assert.equal(c.width, 100);
    drawn.push(f.live.get("client")?.draw ?? 1);
  }
  assert.ok(drawn.filter((u) => u > 0.05 && u < 0.95).length > 5, "矩形是画出来的，不是一下子出现");
  assert.ok(drawn.every((u, i) => i === 0 || u >= drawn[i - 1] - 1e-9), "越画越全");
  assert.equal(drawn[drawn.length - 1], 1);
  assert.ok(tl.pens.some((p) => p.el.id === "client" && p.t1 > p.t0), "有笔在画它");
  // 字幕跟着句子
  assert.equal(tl.frameAt(s0.start + 0.1).caption, "A client sends a request to the server.");
  // 最后一帧：旧图形淡出删掉了，dot 在终点
  const last = tl.frameAt(tl.duration);
  assert.ok(!last.elements.some((e) => e.id === "old"));
  const dot = last.elements.find((e) => e.id === "dot")!;
  assert.equal(dot.x, 540);
});

test("a word spelled out for the voice is joined again on screen", () => {
  assert.equal(unspell("D N S 就像通讯录，I P 是门牌号"), "DNS 就像通讯录，IP 是门牌号");
  assert.equal(unspell("Plan A B 都行"), "Plan AB 都行");
  assert.equal(unspell("A client sends I am"), "A client sends I am");
  const tl = buildTimeline([{ v: 2, runId: "r", targetRev: 1, step: 1, total: 1, say: "D N S 在哪。", beats: [] }], materialize);
  assert.equal(tl.frameAt(tl.steps[0].start + 0.1).caption, "DNS 在哪。");
  assert.equal(tl.steps[0].sentences[0].text, "D N S 在哪。", "念的还是拆开的");
});

test("send cue runs along the arrow; move follows its path, not a straight line", () => {
  const tl = buildTimeline(run, materialize);
  let sent = false;
  for (let t = 0; t < tl.steps[0].end + 2; t += 0.05) {
    const f = tl.frameAt(t);
    const c = f.cues.find((a) => a.cue.kind === "send");
    if (c && c.paths && c.paths[0].length === 2 && c.paths[0][0].x === 108) sent = true;
  }
  assert.ok(sent, "send 沿箭头的点走");
  const s1 = tl.steps[1];
  let mid: El | undefined;
  for (let t = s1.start; t < s1.end; t += 0.05) {
    const d = tl.frameAt(t).elements.find((e) => e.id === "dot");
    if (d && (d.x as number) > 200 && (d.x as number) < 400) mid = d;
  }
  assert.ok(mid, "走到半路");
  assert.equal(mid!.y, 20, "沿路径（水平线）走，y 不变");
});

test("seeking is pure: the same time gives the same frame", () => {
  const tl = buildTimeline(run, materialize);
  const t = tl.steps[1].start + 0.4;
  const a = JSON.stringify(tl.frameAt(t).elements);
  tl.frameAt(0);
  tl.frameAt(tl.duration);
  assert.equal(JSON.stringify(tl.frameAt(t).elements), a);
});

test("plot parameter p is re-evaluated per frame (a travelling wave, not a flattening one)", () => {
  const meta = (p: number) => ({ fn: "sin(x + p)", p, domain: [0, 6.283185], range: [-1, 1], box: { x: 0, y: 0, width: 600, height: 200 }, samples: 8 });
  const pts = (p: number) => Array.from({ length: 9 }, (_, k) => {
    const x = (6.283185 * k) / 8;
    return [(600 * k) / 8, 100 - 100 * Math.sin(x + p)];
  });
  const line = (p: number) => {
    const abs = pts(p);
    return { type: "line", id: "w", x: abs[0][0], y: abs[0][1], points: abs.map(([x, y]) => [x - abs[0][0], y - abs[0][1]]), width: 600, height: 200, customData: { dockPlot: meta(p) } };
  };
  const plotRun: TraceStep[] = [
    { v: 2, runId: "p", targetRev: 1, step: 1, total: 1, say: "shift", base: { elements: [{ ...line(0), version: 1 } as El], pending: [] }, beats: [{ op: "edit", duration: 2, set: [{ ...line(Math.PI), version: 2 } as El] }] },
  ];
  const tl = buildTimeline(plotRun, materialize);
  const s = tl.steps[0];
  // 补间中点（minJerk(0.5) = 0.5）：按 p = π/2 求值，振幅不变；直接插值点的话会压成一条直线
  const mid = tl.frameAt(s.start + 1).elements.find((e) => e.id === "w")!;
  const ys = (mid.points as number[][]).map((p) => p[1] + (mid.y as number));
  const amp = Math.max(...ys) - Math.min(...ys);
  assert.ok(amp > 150, `振幅还在：${amp}`);
});

test("camera: a step already in view does not move; an explicit camera cue does", () => {
  const tl = buildTimeline(run, materialize);
  const view = { width: 1200, height: 800 };
  const segs = resolveCamera(tl, view);
  const before = cameraAt(segs, 0);
  const after = cameraAt(segs, tl.duration);
  assert.ok(Number.isFinite(after.zoom) && after.zoom <= 1);
  assert.ok(before.zoom > 0);
  const camRun: TraceStep[] = [
    { ...run[0] },
    { v: 2, runId: "r", targetRev: 3, step: 2, total: 2, say: "zoom", beats: [{ op: "camera", cue: { kind: "camera", fit: ["server"], padding: 20 } }] },
  ];
  const tl2 = buildTimeline(camRun, materialize);
  const end = cameraAt(resolveCamera(tl2, view), tl2.duration);
  assert.ok(Math.abs(end.cx - 550) < 1 && end.zoom > 1.5, JSON.stringify(end));
});

test("legacy (v1) snapshots still play: new things draw in, removed ones fade", () => {
  const legacy: TraceStep[] = [
    { runId: "l", targetRev: 2, step: 1, total: 2, say: "one", elements: [], pending: [rect("a", 0, 0)], cues: [] },
    { runId: "l", targetRev: 2, step: 2, total: 2, say: "two", elements: [], pending: [rect("b", 200, 0)], cues: [{ kind: "pulse", id: "b" }] },
  ];
  const tl = buildTimeline(legacy, materialize);
  const end = tl.frameAt(tl.duration).elements.map((e) => e.id);
  assert.deepEqual(end, ["b"]);
  assert.ok(tl.frameAt(tl.steps[0].end - 0.05).elements.some((e) => e.id === "a"));
  assert.equal(freshRun(legacy, 2)?.length, 2);
  assert.equal(freshRun(legacy, 3), null);
});

test("a later beat touching a moving box (an arrow binds to it) does not cut its move short", () => {
  const box = (x: number, bound?: unknown[]) => ({ type: "rectangle", id: "pick", x, y: 0, width: 100, height: 70, version: 1, ...(bound ? { boundElements: bound } : {}) });
  const run: TraceStep[] = [
    { v: 2, runId: "m", targetRev: 1, step: 1, total: 2, say: "a", beats: [{ op: "edit", setPending: [box(0)] }] },
    {
      v: 2, runId: "m", targetRev: 1, step: 2, total: 2, say: "one two three four five six",
      beats: [
        { op: "move", at: 0, duration: 2, target: "pick", path: [[50, 35], [1050, 35]], setPending: [box(1000)] },
        // 0.5 秒后一条箭头连到它身上：只改了 boundElements
        { op: "edit", at: 0.5, set: [box(1000, [{ type: "arrow", id: "back" }]) as El] },
        // 1 秒时改颜色：只补间颜色，位置照样沿路径走
        { op: "edit", at: 1, duration: 0.5, set: [{ ...box(1000, [{ type: "arrow", id: "back" }]), strokeColor: "#e03131" } as El] },
      ],
    },
  ];
  const tl = buildTimeline(run, materialize);
  const s = tl.steps[1].start;
  const mid = tl.frameAt(s + 1).elements.find((e) => e.id === "pick")!;
  assert.ok((mid.x as number) > 300 && (mid.x as number) < 700, `沿路径走到一半：${mid.x}`);
  const later = tl.frameAt(s + 1.6).elements.find((e) => e.id === "pick")!;
  assert.equal(later.strokeColor, "#e03131", "颜色补间也生效");
  assert.ok((later.x as number) < 1000, `还在路上：${later.x}`);
  const end = tl.frameAt(tl.duration).elements.find((e) => e.id === "pick")!;
  assert.equal(end.x, 1000);
  assert.deepEqual(end.boundElements, [{ type: "arrow", id: "back" }]);
});

test("long camera moves pull back mid-way and take a little longer", () => {
  const run: TraceStep[] = [
    { v: 2, runId: "c", targetRev: 1, step: 1, total: 2, say: "a", beats: [{ op: "edit", setPending: [{ type: "rectangle", id: "a", x: 0, y: 0, width: 100, height: 60 }, { type: "rectangle", id: "b", x: 6000, y: 0, width: 100, height: 60 }] }, { op: "camera", cue: { kind: "camera", fit: ["a"], padding: 60 } }] },
    { v: 2, runId: "c", targetRev: 1, step: 2, total: 2, say: "b", beats: [{ op: "camera", cue: { kind: "camera", fit: ["b"], padding: 60 } }] },
  ];
  const tl = buildTimeline(run, materialize);
  const segs = resolveCamera(tl, { width: 1200, height: 800 });
  const last = segs[segs.length - 1];
  assert.ok(last.t1 - last.t0 > 1, `远距离换场景多给时间：${last.t1 - last.t0}`);
  const mid = cameraAt(segs, (last.t0 + last.t1) / 2);
  assert.ok(mid.zoom < Math.min(last.from.zoom, last.to.zoom) * 0.6, `中途拉远：${mid.zoom}`);
  assert.equal(cameraAt(segs, last.t1).zoom, last.to.zoom);
});

test("narration: real clip lengths drive the steps, and each word lands inside its own sentence", () => {
  const box = (id: string) => rect(id, 0, 0);
  const said: TraceStep[] = [
    { v: 2, runId: "n", targetRev: 1, step: 1, total: 2, say: "先画甲。再画乙和丙。", beats: [
      { op: "edit", at: "甲", enter: "none", setPending: [box("a")] },
      { op: "edit", at: "丙", enter: "none", setPending: [box("b")] },
    ] },
    { v: 2, runId: "n", targetRev: 1, step: 2, total: 2, say: "结束。", beats: [] },
  ];
  assert.deepEqual(spokenLines(said), ["先画甲。", "再画乙和丙。", "结束。"]);
  assert.deepEqual(spokenLines(said, 1), ["结束。"]);
  const clips: Record<string, number> = { "先画甲。": 6, "再画乙和丙。": 1, "结束。": 2 };
  const est = buildTimeline(said, materialize);
  const real = buildTimeline(said, materialize, { seconds: (s) => clips[s] });
  const [s0, s1] = real.steps;
  assert.ok(Math.abs(s0.end - s0.start - (6 + SENTENCE_GAP + 1)) < 1e-9, "这一步就是两句话加停顿");
  assert.ok(Math.abs(s0.sentences[1].t0 - (s0.start + 6 + SENTENCE_GAP)) < 1e-9);
  assert.ok(Math.abs(s1.end - s1.start - 2) < 1e-9);
  const seen = (id: string) => {
    for (let t = 0; t < real.duration; t += 0.01) if (real.frameAt(t).elements.some((e) => e.id === id)) return t - s0.start;
    return -1;
  };
  // 「甲」在慢的第一句三分之二处；「丙」在第二句里，不会按全长平均分到第一句去
  assert.ok(Math.abs(seen("a") - 4) < 0.02, String(seen("a")));
  assert.ok(seen("b") > 6 + SENTENCE_GAP && seen("b") < 7 + SENTENCE_GAP, String(seen("b")));
  // 只有一句到了：到了的按真的，没到的按估的
  const partial = buildTimeline(said, materialize, { seconds: (s) => (s === "先画甲。" ? 6 : undefined) });
  assert.ok(Math.abs(partial.steps[1].end - partial.steps[1].start - (est.steps[1].end - est.steps[1].start)) < 1e-9);
});

test("remapTime keeps the same step at the same progress when lengths change", () => {
  const a = buildTimeline(run, materialize);
  const b = buildTimeline(run, materialize, { seconds: () => 9 });
  const mid = (tl: typeof a, k: number) => (tl.steps[k].start + tl.steps[k].end) / 2;
  assert.ok(Math.abs(remapTime(a, b, mid(a, 1)) - mid(b, 1)) < 1e-9);
  assert.equal(remapTime(a, b, 0), 0, "还没开始");
  assert.ok(Math.abs(remapTime(a, a, 1.234) - 1.234) < 1e-9);
  assert.ok(remapTime(a, b, a.duration) <= b.duration);
});

test("long captions come one line at a time, split where a speaker would breathe", () => {
  assert.deepEqual(captionPieces("第一步，找地址。"), ["第一步，找地址。"]);
  const zh = captionPieces("把常用的答案放在手边的架子上，下次再有人问起来，伸手就能拿到，不用再跑一趟图书馆。");
  assert.ok(zh.length >= 2 && zh.every((s) => [...s].length <= 30), JSON.stringify(zh));
  assert.equal(zh.join(""), "把常用的答案放在手边的架子上，下次再有人问起来，伸手就能拿到，不用再跑一趟图书馆。");
  const en = captionPieces("A cache is a shelf right beside your desk: the answers you keep asking for stay there.");
  assert.deepEqual(en, ["A cache is a shelf right beside your desk:", "the answers you keep asking for stay there."]);
  // 一口气没有标点的长句子，断在词之间，不剩一小截尾巴。
  const run = captionPieces("this sentence simply goes on and on without any punctuation at all until the caption is far too wide");
  assert.ok(run.length === 2 && Math.abs(run[0].length - run[1].length) < 25, JSON.stringify(run));
});
