// 推理强度滑杆：有哪几格、滑块怎么吸住。
import assert from "node:assert/strict";
import { test } from "node:test";
import { Slide } from "../src/components/effort/slide.ts";
import { effortStops } from "../src/dock/effort.ts";

const ids = (...args: Parameters<typeof effortStops>) => effortStops(...args).map((s) => s.id);
const heat = (options: string[], id: string) => effortStops(options, id, "").find((s) => s.id === id)!.heat;

test("默认不是某一档：单独给一格，选过别的也还在", () => {
  assert.deepEqual(ids(["low", "high"], "high", ""), ["", "low", "high"]);
});

test("默认就是某一档：不多给一格", () => {
  assert.deepEqual(ids(["low", "medium", "high"], "high", "medium"), ["low", "medium", "high"]);
});

test("老 Dock 不报默认：回不去，只有正停在上面才列", () => {
  assert.deepEqual(ids(["low", "high"], "high"), ["low", "high"]);
  assert.deepEqual(ids(["low", "high"], ""), ["", "low", "high"]);
});

test("现在这一档不在模型的列表里：按强弱插进去", () => {
  assert.deepEqual(ids(["none", "low", "max"], "high", ""), ["", "none", "low", "high", "max"]);
  assert.deepEqual(ids(["low", "high"], "turbo", "low"), ["low", "high", "turbo"]);
});

test("同一个名字，档位多少都一样热", () => {
  assert.equal(heat(["low", "high", "max"], "high"), heat(["low", "medium", "high", "xhigh", "max"], "high"));
});

test("模型自己起的名字：原样显示，热度夹在两边中间，越往右越热", () => {
  const stops = effortStops(["low", "deep", "deeper", "max"], "low", "low");
  assert.equal(stops[1].name, "deep");
  const heats = stops.map((s) => s.heat);
  assert.deepEqual(heats, [...heats].sort((a, b) => a - b));
  assert.ok(effortStops(["fast", "slow"], "fast", "fast").every((s) => Number.isFinite(s.heat)));
});

const settle = (s: Slide) => {
  let t = 0;
  while (s.step(1 / 60, (t += 1 / 60)) && t < 10);
  return t;
};

test("松手弹到最近那格，停得下来", () => {
  const s = new Slide([0, 0.2, 0.6, 1], 0);
  s.drag(2.3);
  assert.equal(s.drop(), 2);
  assert.ok(settle(s) < 3);
  assert.equal(s.v, 2);
  assert.equal(s.index, 2);
  assert.equal(s.heat, 0.6);
});

test("靠近一格就被吸住，拖出头也不会越界", () => {
  const s = new Slide([0, 0.5, 1], 0);
  s.drag(1.2);
  assert.ok(Math.abs(s.to - 1) < 0.1);
  s.drag(9);
  assert.equal(s.drop(), 2);
  s.drag(-9);
  assert.equal(s.drop(), 0);
});

test("只有一档也不出错", () => {
  const s = new Slide([0.62], 0);
  s.drag(3);
  assert.equal(s.drop(), 0);
  settle(s);
  assert.equal(s.heat, 0.62);
});
