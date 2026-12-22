import assert from "node:assert/strict";
import { test } from "node:test";

import { splitArrowEnds, unsaved } from "../src/skeleton.ts";

test("arrow ends on images (same batch or already drawn) are bound by hand, not by convertToExcalidrawElements", () => {
  const pending = [
    { type: "image", id: "laptop", fileId: "f" },
    { type: "rectangle", id: "cloud" },
    { type: "arrow", id: "ask", start: { id: "laptop" }, end: { id: "cloud" } },
    { type: "arrow", id: "back", start: { id: "cloud" }, end: { id: "drawn" } },
    { type: "arrow", id: "lost", start: { id: "nowhere" }, end: { id: "cloud" } },
  ];
  const { skeletons, manual } = splitArrowEnds(pending, new Map([["drawn", "rectangle"]]));
  const ask = skeletons.find((s) => s.id === "ask")!;
  assert.equal(ask.start, undefined, "图片端交给 Excalidraw 会抛 undefined.id");
  assert.deepEqual(ask.end, { id: "cloud" }, "同一批里的矩形照常让 Excalidraw 绑");
  assert.equal(skeletons.find((s) => s.id === "back")!.end, undefined, "已经画好的目标：拿掉，事后补");
  assert.equal(skeletons.find((s) => s.id === "lost")!.start, undefined, "不存在的目标：拿掉");
  assert.deepEqual(manual, [
    { arrow: "ask", end: "start", target: "laptop" },
    { arrow: "back", end: "end", target: "drawn" },
  ]);
  // 原骨架不被改
  assert.deepEqual(pending[2].start, { id: "laptop" });
});

test("shapes just drawn from skeletons are always sent back, even when an earlier drawing had the same version", () => {
  const all = [
    { id: "poster", version: 1 },
    { id: "poster-label", version: 1, containerId: "poster" },
    { id: "kept", version: 3 },
    { id: "moved", version: 4 },
  ];
  const synced = new Map([["poster", 1], ["poster-label", 1], ["kept", 3], ["moved", 3]]);
  assert.deepEqual(unsaved(all, synced, []).map((e) => e.id), ["moved"]);
  assert.deepEqual(unsaved(all, synced, ["poster"]).map((e) => e.id), ["poster", "poster-label", "moved"]);
});
