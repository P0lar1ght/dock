import assert from "node:assert/strict";
import { test } from "node:test";

import { brief, idsOf, intersects, line, shapes, snapshotElements, sortByRemoteOrder, viewportOf, wholeView, type El } from "../src/geometry.ts";

const el = (o: Partial<El> & { id: string; type: string }): El => ({ x: 0, y: 0, width: 100, height: 50, ...o }) as El;

const box = el({ id: "a", type: "rectangle", x: 10, y: 20, width: 180, height: 80 });
const label = el({ id: "a-label", type: "text", containerId: "a", text: "登录" });
const other = el({ id: "b", type: "rectangle", x: 400, y: 0 });
const arrow = el({ id: "e1", type: "arrow", x: 190, y: 60, width: 210, height: 0, startBinding: { elementId: "a" }, endBinding: { elementId: "b" } });
const arrowLabel = el({ id: "e1-label", type: "text", containerId: "e1", text: "成功" });
const loose = el({ id: "e2", type: "arrow", startBinding: { elementId: "a" }, endBinding: { elementId: "c" } });
const gone = el({ id: "d", type: "ellipse", isDeleted: true });
const all = [box, label, other, arrow, arrowLabel, loose, gone];

test("brief / line carry the container label and normalise negative sizes", () => {
  assert.deepEqual(brief(box, all), { id: "a", type: "rectangle", label: "登录", x: 10, y: 20, width: 180, height: 80 });
  const flipped = brief(el({ id: "f", type: "rectangle", x: 100, y: 100, width: -40, height: -20 }), all);
  assert.deepEqual([flipped.x, flipped.y, flipped.width, flipped.height], [60, 80, 40, 20]);
  assert.equal(line(brief(box, all)), "rectangle a「登录」 (10,20) 180×80");
});

test("shapes drops container texts and deleted elements", () => {
  assert.deepEqual(shapes(all).map((e) => e.id), ["a", "b", "e1", "e2"]);
});

test("idsOf keeps non-empty strings only", () => {
  assert.deepEqual(idsOf({ ids: ["a", "", 3, "b"] }), ["a", "b"]);
  assert.deepEqual(idsOf({ ids: "a" }), ["a"]);
  assert.deepEqual(idsOf(undefined), []);
});

test("viewportOf converts scroll and zoom to canvas coordinates; intersects uses bounding boxes", () => {
  const view = viewportOf({ scrollX: -100, scrollY: 50, width: 800, height: 600, zoom: { value: 2 } });
  assert.deepEqual(view, { x: 100, y: -50, width: 400, height: 300, zoom: 2 });
  assert.equal(intersects(box, view), true, "从 10 到 190，跨过 100");
  assert.equal(intersects(other, view), true, "400 正好在右边界上");
  assert.equal(intersects(el({ id: "far", type: "rectangle", x: 600, y: 0 }), view), false);
  assert.equal(intersects(el({ id: "neg", type: "rectangle", x: 99, y: 0, width: -50 }), view), false, "负宽度按包围盒算");
});

test("snapshotElements takes picked shapes, their labels, and arrows with both ends picked", () => {
  assert.deepEqual(snapshotElements(all, []).map((e) => e.id), ["a", "a-label", "b", "e1", "e1-label", "e2"]);
  assert.deepEqual(snapshotElements(all, ["a"]).map((e) => e.id), ["a", "a-label"]);
  assert.deepEqual(snapshotElements(all, ["a", "b"]).map((e) => e.id), ["a", "a-label", "b", "e1", "e1-label"]);
  assert.deepEqual(snapshotElements(all, ["a-label"]).map((e) => e.id), [], "标签文字本身不算选中的图形");
  assert.deepEqual(snapshotElements(all, ["d"]), [], "删掉的不截");
});

test("idsOf 认模型端的各种写法（数组 / item 包装 / 裸值）", () => {
  assert.deepEqual(idsOf({ ids: ["a", "b"] }), ["a", "b"]);
  assert.deepEqual(idsOf({ ids: { item: ["a", "b"] } }), ["a", "b"]);
  assert.deepEqual(idsOf({ ids: "a" }), ["a"]);
  assert.deepEqual(idsOf({ ids: { item: "a" } }), ["a"]);
  assert.deepEqual(idsOf({ ids: [["a"], ["b"]] }), ["a", "b"]);
  assert.deepEqual(idsOf({}), []);
});

test("按服务端顺序排 z 序：不在远端里的接在后面", () => {
  const merged = [{ id: "b" }, { id: "x" }, { id: "a" }];
  assert.deepEqual(sortByRemoteOrder(merged, ["a", "b"]).map((e) => e.id), ["a", "b", "x"]);
  assert.deepEqual(sortByRemoteOrder(merged, ["b", "a"]).map((e) => e.id), ["b", "a", "x"]);
  assert.deepEqual(sortByRemoteOrder(merged, []).map((e) => e.id), ["b", "x", "a"]);
});

test("within：整个落在视野里、四边让出工具条（按缩放换算）", async () => {
  const { within } = await import("../src/geometry.ts");
  const view = { x: 0, y: 0, width: 1000, height: 800, zoom: 2 };
  const pad = { top: 72, right: 40, bottom: 80, left: 40 };
  const box = (x: number, y: number, width = 100, height = 50) => ({ id: "a", type: "rectangle", x, y, width, height }) as never;
  assert.equal(within(box(100, 100), view, pad), true);
  // 上边进了工具条（72px / 2 = 36）：不算看得见。
  assert.equal(within(box(100, 30), view, pad), false);
  // 下边：800 - 40 = 760 以下被挡住。
  assert.equal(within(box(100, 720), view, pad), false);
  assert.equal(within(box(100, 700), view, pad), true);
  // 负宽高（从右往左画的）按包围盒算。
  assert.equal(within(box(200, 200, -100, -50), view, pad), true);
});

test("整页正好放满：三格分镜不按 10% 取整，让开工具条；小图不放大，空板不动", () => {
  const frames = [0, 1800, 3600].map((x, i) => ({ id: `s${i}`, type: "image", x, y: 0, width: 1600, height: 900 })) as unknown as El[];
  const pad = { top: 72, right: 40, bottom: 80, left: 40 };
  const view = { width: 860, height: 850 };
  const cam = wholeView(frames, view, pad)!;
  assert.ok(Math.abs(cam.zoom - 780 / 5200) < 1e-9);
  const at = (x: number, y: number) => [(x - cam.cx) * cam.zoom + view.width / 2, (y - cam.cy) * cam.zoom + view.height / 2];
  assert.ok(Math.abs(at(0, 0)[0] - 40) < 1e-6 && Math.abs(at(5200, 0)[0] - 820) < 1e-6);
  assert.ok(at(0, 0)[1] >= 72 && at(0, 900)[1] <= 770);
  assert.equal(wholeView([frames[0]].map((e) => ({ ...e, width: 200, height: 100 })), view, pad)!.zoom, 1);
  assert.equal(wholeView([], view, pad), null);
  // 场景的名字写在框外面：也要露在工具条底下。
  const named = wholeView(frames.map((e) => ({ ...e, customData: { dockScene: { id: "a", title: "名字" } } })), view, pad)!;
  const top = Math.min(...frames.map((e) => e.y)) - 50;
  assert.ok((top - named.cy) * named.zoom + view.height / 2 >= pad.top, "名字被工具条压住了");
});
