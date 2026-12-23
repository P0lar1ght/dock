import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ACTIVITY_KINDS, ACTOR_H, BACKDROP_NAMES, EMOTE_NAMES, FX_NAMES, MOOD_NAMES, MOTION_NAMES, POSES, PROP_NAMES, Pen, ROLE_NAMES,
  Performer, actorAt, backdropDark, backdropDye, boundsOf, catalog, drawBackdrop, drawEmote, drawFx, drawProp, inkLength, lookOf, movedBy, paint, propSize, propState, reveal, svgDoc,
  type Ctx2D, type Mark,
} from "../src/sketch/index.ts";

const finite = (marks: readonly Mark[], what: string) => {
  assert.ok(marks.length > 0, `${what} 什么都没画`);
  for (const m of marks) for (const [x, y] of m.pts) assert.ok(Number.isFinite(x) && Number.isFinite(y), `${what} 有坏坐标`);
};

test("每个角色、姿势、情绪都画得出来，没有坏坐标，人大约站在自己的框里", () => {
  for (const role of ROLE_NAMES) finite(actorAt({ role, pose: "stand" }, 1).marks, role);
  for (const pose of POSES) for (const t of [0, 0.4, 3.7]) finite(actorAt({ role: "me", pose, since: t }, t).marks, pose);
  for (const mood of MOOD_NAMES) finite(actorAt({ role: "woman", pose: "stand", mood, talk: 0.6 }, 2).marks, mood);
  const b = boundsOf(actorAt({ role: "me", pose: "stand", emote: "", still: true }, 0).marks);
  assert.ok(b.h > 150 && b.h < ACTOR_H + 30, `身高 ${b.h}`);
  assert.ok(Math.abs(b.y + b.h) < 14, `脚踩在原点上：${b.y + b.h}`);
});

test("每种物件、记号、特效、整体动作都画得出来", () => {
  for (const kind of PROP_NAMES) {
    const p = new Pen(1);
    drawProp(p, { kind, t: 1, ...propState(kind, undefined, undefined), text: "Hi" });
    finite(p.marks, kind);
    const face = new Pen(1);
    drawProp(face, { kind, t: 1, ...propState(kind, undefined, undefined), mood: "happy" });
    assert.ok(face.marks.length > p.marks.length, `${kind} 长出脸来`);
    const { w, h } = propSize(kind);
    assert.ok(w > 0 && h > 0, kind);
  }
  for (const e of EMOTE_NAMES) { const p = new Pen(1); drawEmote(p, e, 0.8); finite(p.marks, e); }
  for (const k of FX_NAMES) { const p = new Pen(1); drawFx(p, k, 0.4, 0.4, 120); finite(p.marks, k); }
  for (const b of BACKDROP_NAMES) for (const t of [0, 7.3]) finite(drawBackdrop(b, t), b);
  for (const m of MOTION_NAMES) for (const u of [0, 0.3, 0.7, 1]) for (const v of Object.values(movedBy(m, u, u))) assert.ok(Number.isFinite(v), m);
});

test("同一时刻画两遍一模一样（拖进度、导出都靠它），不同时刻人在动", () => {
  const at = (t: number) => JSON.stringify(actorAt({ role: "host", pose: "wave" }, t).marks);
  assert.equal(at(1.234), at(1.234));
  assert.notEqual(at(1.1), at(1.3));
});

test("一笔笔描：长度只增不减，描完就是原样，笔尖始终给得出来", () => {
  const marks = actorAt({ role: "chef", pose: "present", still: true }, 0).marks;
  let last = -1;
  for (let i = 0; i <= 20; i++) {
    const { marks: part, tip } = reveal(marks, i / 20);
    const len = inkLength(part);
    assert.ok(len >= last - 1e-6, `第 ${i} 格变短了`);
    last = len;
    if (i > 0 && i < 20) assert.ok(tip && Number.isFinite(tip[0]));
  }
  assert.equal(reveal(marks, 1).marks.length, marks.length);
});

test("姿势之间是过渡，不是跳变；手能够到指定的点", () => {
  const hand = (since: number) => actorAt({ role: "me", pose: "cheer", fromPose: "stand", since, still: true }, 5).at.handA;
  const [a, b, c] = [hand(0), hand(0.16), hand(0.4)];
  const d = (p: readonly number[], q: readonly number[]) => Math.hypot(p[0] - q[0], p[1] - q[1]);
  assert.ok(d(a, c) > 40, "两个姿势手的位置差得远");
  assert.ok(d(a, b) > 5 && d(b, c) > 5, "中间有过渡");
  for (const flip of [false, true]) {
    const want = [flip ? -45 : 45, -140] as const;
    const got = actorAt({ role: "me", pose: "write", reach: want, flip, still: true }, 0).at.handA;
    assert.ok(d(got, want) < 14, `手在 ${got}，要到 ${want}`);
  }
});

test("画到 canvas 和出 SVG 用的是同一串笔画", () => {
  const calls: string[] = [];
  const ctx = new Proxy({} as Record<string, unknown>, {
    get: (o, k: string) => (k in o ? o[k] : (...a: unknown[]) => { calls.push(k); return k === "measureText" ? { width: a.length } : undefined; }),
    set: (o, k: string, v) => { o[k] = v; return true; },
  }) as unknown as Ctx2D;
  const marks = actorAt({ role: "robot", pose: "idea" }, 0.5).marks;
  paint(ctx, marks);
  assert.ok(calls.includes("fill"));
  const svg = svgDoc(marks, { x: -65, y: -220, w: 130, h: 220 });
  assert.match(svg, /^<svg [^>]*viewBox="-65 -220 130 220"/);
  assert.ok(!/NaN|undefined/.test(svg));
});

test("名单里的每一项都有说明", () => {
  const c = catalog();
  assert.ok(Object.keys(c.roles).length >= 40 && Object.keys(c.props).length >= 150 && Object.keys(c.poses).length >= 40);
  for (const group of [c.roles, c.props, c.fx, c.motions]) for (const [k, v] of Object.entries(group)) assert.ok(v.note.length > 0, k);
  for (const [k, v] of Object.entries(c.poses)) assert.ok(v.length > 0, k);
});

test("表演：每件事从头到尾都演得出来，手里、头顶写的东西都是有的", () => {
  for (const kind of ACTIVITY_KINDS) {
    const p = new Performer();
    p.set({ kind }, 0);
    for (let t = 0; t < 70; t += 0.9) finite(actorAt({ role: "host", ...p.at(t) }, t).marks, `${kind}@${t}`);
  }
});

test("表演：干久了会换姿势，命令跑久了先坐下再打瞌睡", () => {
  const p = new Performer();
  p.set({ kind: "run" }, 0);
  assert.equal(p.at(1).pose, "type");
  const seen = new Set<string>();
  for (let t = 0; t < 60; t += 0.5) seen.add(p.at(t).pose);
  assert.ok(seen.size >= 5, [...seen].join());
  assert.equal(p.at(30).pose, "sip");
  assert.equal(p.at(59).pose, "sleep");
  assert.ok(p.resting(59));
  // 想事情是一直想下去的，不会定住。
  p.set({ kind: "think" }, 60);
  assert.equal(p.resting(500), false);
  assert.notEqual(p.at(66).pose, p.at(62).pose);
});

test("表演：一口气跑一串小工具不抽搐，要你点头立刻演", () => {
  const p = new Performer();
  p.set({ kind: "read" }, 10);
  p.set({ kind: "search" }, 10.1);
  p.set({ kind: "write" }, 10.2);
  assert.equal(p.at(10.3).pose, "read", "刚开始读，先演一会儿");
  assert.equal(p.at(10.6).pose, "type", "中间一闪而过的那件不演");
  assert.equal(p.at(10.6).fromPose, "read", "从刚才的样子过渡过来");
  p.set({ kind: "wait" }, 10.7);
  assert.equal(p.at(10.71).pose, "wave");
});

test("表演：听得出话里的情绪，换语气不翻来覆去", () => {
  const p = new Performer();
  p.set({ kind: "talk", text: "没想到这里有两份。" }, 0);
  assert.equal(p.at(1).pose, "idea");
  p.set({ kind: "talk", text: "抱歉，刚才那步没成。" }, 0.5);
  assert.equal(p.at(1).pose, "idea", "一种语气至少讲一会儿");
  p.set({ kind: "talk", text: "抱歉，刚才那步没成。" }, 2.5);
  assert.deepEqual([p.at(3).pose, p.at(3).mood], ["beg", "worried"]);
  p.set({ kind: "talk", text: "文件在 src 下面。" }, 5);
  assert.equal(p.at(5).mood, "worried", "平常的一句：接着讲，不急着换");
  assert.equal(p.at(12).mood, "happy", "讲着讲着回到平常");
});

test("表演：早就干完的直接是最后的样子；没地方摆桌子就站着写", () => {
  const p = new Performer();
  p.set({ kind: "done" }, 100, 99);
  assert.equal(p.at(100).pose, "stand");
  assert.equal(p.at(100).fromPose, undefined);
  assert.ok(p.resting(100));
  const kid = new Performer({ desk: false });
  kid.set({ kind: "write" }, 0);
  assert.equal(kid.at(1).pose, "write");
});

test("每样东西写了颜色都会变色（彩虹、足球除外），别的地方不跟着变", () => {
  const colors = (kind: (typeof PROP_NAMES)[number], color?: string) => {
    const p = new Pen(3, 3, 1);
    drawProp(p, { kind, t: 1, ...propState(kind, undefined, undefined), color });
    return p.marks.map((m) => `${m.fill}/${m.ink}`);
  };
  const same = PROP_NAMES.filter((k) => colors(k).join() === colors(k, "#e03131").join());
  assert.ok(same.length <= 8, `这些写了颜色也不变：${same.join(" ")}`);
  assert.ok(!same.includes("sun") && !same.includes("atom") && !same.includes("server"));
  const [plain, red] = [colors("tv"), colors("tv", "#e03131")];
  assert.ok(plain.some((c, i) => c !== red[i]) && plain.some((c, i) => c === red[i]), "只换主色");
});

test("能堆高堆矮的东西，脸长在它身上，不飘在半空", () => {
  for (const kind of ["coins", "stack", "tree", "wall", "blocks"] as const) for (const level of [0.05, 0.2, 0.5, 1]) {
    const state = { ...propState(kind, undefined, undefined), level };
    const bare = new Pen(1);
    drawProp(bare, { kind, t: 1, ...state });
    const alive = new Pen(1);
    drawProp(alive, { kind, t: 1, ...state, mood: "happy" });
    const b = boundsOf(alive.marks);
    // 脸是最后画的：最后几笔的中心得落在它自己的身子里（硬币是立在堆顶上的那一枚）。
    const face = boundsOf(alive.marks.slice(-6));
    const body = boundsOf(bare.marks);
    const top = kind === "coins" ? body.y - 42 : Math.min(body.y, kind === "stack" ? -42 : kind === "wall" ? -60 : 0);
    const cy = face.y + face.h / 2;
    assert.ok(cy > top && cy < 0, `${kind} ${level}：脸在 ${cy.toFixed(0)}，身子顶在 ${top.toFixed(0)}`);
    assert.ok(b.y + b.h < 12, `${kind} ${level} 掉到地下去了`);
  }
});

test("天上只有一个太阳：台上另外放了，布景自带的那个让位；夜晚和太空是黑的", () => {
  for (const [place, thing] of [["nature", "sun"], ["sunset", "sun"], ["desert", "sun"], ["night", "moon"], ["space", "globe"]] as const) {
    const all = drawBackdrop(place, 2).length;
    assert.ok(drawBackdrop(place, 2, new Set([thing])).length < all, `${place} 自带的 ${thing} 没让位`);
    assert.equal(drawBackdrop(place, 2, new Set(["cat"])).length, all);
  }
  assert.deepEqual(BACKDROP_NAMES.filter(backdropDark), ["night", "space"]);
});

test("夕阳里的太阳是红的，别处还是黄的", () => {
  assert.equal(backdropDye("sunset", "sun"), "#ff7a45");
  assert.equal(backdropDye("sunset", "cat"), undefined);
  assert.equal(backdropDye("nature", "sun"), undefined);
});

test("a blob creature changes colour as a whole, people only change clothes", () => {
  const red = lookOf("virus", { color: "#ff8787" });
  assert.equal(red.skin, "#ff8787");
  assert.notEqual(red.color, "#ff8787", "边角深一点，看得出层次");
  assert.equal(lookOf("virus", { color: "#ff8787", skin: "#ffffff" }).skin, "#ffffff", "自己写了身体颜色的照写的来");
  assert.equal(lookOf("dev", { color: "#ff8787" }).skin, lookOf("dev").skin);
  assert.equal(lookOf("cat", { color: "#ff8787" }).skin, lookOf("cat").skin);
});
