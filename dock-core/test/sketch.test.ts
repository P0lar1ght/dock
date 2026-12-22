import assert from "node:assert/strict";
import { test } from "node:test";
import {
  ACTOR_H, BACKDROP_NAMES, EMOTE_NAMES, FX_NAMES, MOOD_NAMES, MOTION_NAMES, POSES, PROP_NAMES, Pen, ROLE_NAMES,
  actorAt, boundsOf, catalog, drawBackdrop, drawEmote, drawFx, drawProp, inkLength, movedBy, paint, propSize, propState, reveal, svgDoc,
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
