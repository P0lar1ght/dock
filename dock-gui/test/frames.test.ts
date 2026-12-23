// 借帧：借得到就只认主窗口的帧，借不到照系统的；一次登记只跑一次。
import assert from "node:assert/strict";
import { test } from "node:test";
import vm from "node:vm";
import { FRAME_SHIM } from "../src/features/mcp-apps/frames.ts";

function page() {
  let native: ((t: number) => void)[] = [];
  const sent: unknown[] = [];
  const parent = { postMessage: (m: unknown) => void sent.push(m) };
  const clock = { now: 0 };
  const user = { hasBeenActive: false };
  let onMessage: (e: unknown) => void = () => {};
  const window = {
    parent,
    requestAnimationFrame: (cb: (t: number) => void) => native.push(cb),
    cancelAnimationFrame: (_: number) => {},
    addEventListener: (_: string, f: (e: unknown) => void) => (onMessage = f),
  };
  const thrown: unknown[] = [];
  vm.runInNewContext(FRAME_SHIM.replace(/<\/?script>/g, ""), {
    window,
    navigator: { userActivation: user },
    performance: { now: () => clock.now, timeOrigin: 50_000 },
    setTimeout: (f: () => void) => {
      try {
        f();
      } catch (e) {
        thrown.push(e);
      }
    },
  });
  const ran: number[] = [];
  return {
    window,
    user,
    sent,
    thrown,
    ran,
    ask: () => window.requestAnimationFrame((t) => void ran.push(t)),
    /** 主窗口把这一刻的帧发来。 */
    tick: (t: number, source: unknown = parent) => {
      clock.now = Math.max(clock.now, t);
      let stopped = false;
      onMessage({ source, data: { "dock:frame": 50_000 + t }, stopImmediatePropagation: () => (stopped = true) });
      return stopped;
    },
    /** 系统自己的一帧。 */
    paint: (t: number) => {
      clock.now = Math.max(clock.now, t);
      const due = native;
      native = [];
      for (const cb of due) cb(t);
    },
  };
}

test("while the host lends frames, the native one never draws the same moment twice", () => {
  const p = page();
  p.ask();
  p.tick(8);
  p.ask();
  p.paint(16);
  assert.deepEqual(p.ran, [8]);
  p.tick(16);
  assert.deepEqual(p.ran, [8, 16]);
});

test("without an answer the native frames run, from the first one and again after the host goes quiet", () => {
  const p = page();
  p.ask();
  p.paint(16);
  assert.deepEqual(p.ran, [16]);
  p.ask();
  p.tick(24);
  p.ask();
  p.paint(40);
  assert.deepEqual(p.ran, [16, 24]);
  p.paint(140);
  assert.deepEqual(p.ran, [16, 24, 140]);
});

test("once the user has clicked in, native frames take over and the host is no longer asked", () => {
  const p = page();
  p.ask();
  p.tick(8);
  p.ask();
  assert.equal(p.sent.length, 2);
  p.user.hasBeenActive = true;
  p.tick(16);
  p.paint(16);
  assert.deepEqual(p.ran, [8, 16]);
  p.ask();
  p.paint(24);
  assert.deepEqual(p.ran, [8, 16, 24]);
  assert.equal(p.sent.length, 2);
});

test("one question per frame, however many callbacks; the next frame asks again", () => {
  const p = page();
  const ran: string[] = [];
  p.window.requestAnimationFrame(() => {
    ran.push("a");
    p.window.requestAnimationFrame(() => ran.push("next"));
  });
  p.window.requestAnimationFrame(() => ran.push("b"));
  assert.deepEqual(p.sent, ["dock:frame?"]);
  p.tick(16);
  assert.deepEqual(ran, ["a", "b"]);
  assert.equal(p.sent.length, 2);
  p.tick(24);
  assert.deepEqual(ran, ["a", "b", "next"]);
});

test("a cancelled callback never runs, also when cancelled by an earlier one in the same frame", () => {
  const p = page();
  let later = 0;
  p.window.requestAnimationFrame(() => p.window.cancelAnimationFrame(later));
  later = p.ask();
  p.tick(16);
  p.paint(300);
  assert.deepEqual(p.ran, []);
});

test("a throwing callback does not stop the others, and is still reported", () => {
  const p = page();
  p.window.requestAnimationFrame(() => {
    throw new Error("坏了");
  });
  p.ask();
  p.tick(16);
  assert.deepEqual(p.ran, [16]);
  assert.equal(p.thrown.length, 1);
});

test("time never runs backwards, and only the host is listened to", () => {
  const p = page();
  p.ask();
  assert.equal(p.tick(16, {}), false);
  assert.deepEqual(p.ran, []);
  assert.equal(p.tick(20), true);
  p.ask();
  p.paint(130);
  p.ask();
  p.tick(125);
  assert.deepEqual(p.ran, [20, 130, 130]);
});
