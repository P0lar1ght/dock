import assert from "node:assert/strict";
import { test } from "node:test";

import { clipBytes, Narration, type Clip } from "../src/narration.ts";

const clip = (n: number): Clip => ({ seconds: n, base64: btoa("ab") });
const tick = () => new Promise((r) => setTimeout(r, 0));

test("one request at a time, and jumping elsewhere asks for that place first", async () => {
  const asked: string[] = [];
  const open: (() => void)[] = [];
  const n = new Narration((t) => {
    asked.push(t);
    return new Promise((r) => open.push(() => r(clip(1))));
  }, () => {});
  n.want(["一", "二", "三", "一"]);
  await tick();
  assert.deepEqual(asked, ["一"]);
  n.want(["三", "二"]);
  open.shift()!();
  await tick();
  assert.deepEqual(asked, ["一", "三"]);
  open.shift()!();
  await tick();
  open.shift()!();
  await tick();
  assert.deepEqual(asked, ["一", "三", "二"], "合成过的不再要");
  assert.ok(n.settled("二") && n.get("一"));
});

test("a hiccup is retried; a dead service stops the queue instead of failing line by line", async () => {
  let calls = 0;
  let down = false;
  const n = new Narration(async () => {
    calls++;
    if (down || calls === 1) throw new Error("连不上");
    return clip(1);
  }, () => {});
  await n.all(["一"], () => {});
  assert.equal(n.error, null);
  assert.equal(calls, 2);
  down = true;
  await n.all(["二", "三", "四"], () => {});
  assert.equal(n.error, "连不上");
  assert.equal(calls, 4, "只为第一句试了两次");
  assert.ok(n.settled("四") && !n.get("四"));
  down = false;
  n.retry();
  await n.all(["二", "三"], () => {});
  assert.ok(n.get("三"));
});

test("all() reports progress and survives the queue being replaced meanwhile", async () => {
  const seen: number[] = [];
  const n = new Narration(async () => {
    await tick();
    return clip(1);
  }, () => {});
  const done = n.all(["一", "二", "三"], (k) => seen.push(k));
  n.want(["三"]);
  await done;
  assert.equal(seen.at(-1), 3);
  assert.deepEqual([...new Uint8Array(clipBytes(n.get("一")!))], [97, 98]);
  n.reset();
  assert.equal(n.get("一"), undefined);
});

test("出错后已经合成好的也不用：重播时不会前几句配音、后几句系统语音；重试后又能用", async () => {
  let down = false;
  const n = new Narration(
    async (t) => {
      if (down) throw new Error("连不上");
      return { seconds: t.length, base64: "" };
    },
    () => {},
  );
  await n.all(["一"], () => {});
  down = true;
  await n.all(["一", "二"], () => {});
  assert.equal(n.error, "连不上");
  assert.equal(n.get("一"), undefined);
  down = false;
  n.retry();
  assert.equal(n.get("一")?.seconds, 1);
  await n.all(["一", "二"], () => {});
  assert.equal(n.get("二")?.seconds, 1);
});

test("换配置时还在路上的请求作废：旧声音不放回来，旧错误也不算到新配置头上", async () => {
  for (const oldFails of [false, true]) {
    const open: { ok: (c: Clip) => void; no: (e: Error) => void }[] = [];
    const n = new Narration(() => new Promise((ok, no) => open.push({ ok, no })), () => {});
    n.want(["一"]);
    await tick();
    n.reset();
    n.want(["一"]);
    const old = open.shift()!;
    if (oldFails) old.no(new Error("旧服务挂了"));
    else old.ok(clip(1));
    await tick();
    assert.equal(n.get("一"), undefined);
    assert.equal(n.error, null);
    assert.equal(open.length, 1, "按新配置重新要一次");
    open.shift()!.ok(clip(2));
    await tick();
    assert.equal(n.get("一")?.seconds, 2);
  }
});
