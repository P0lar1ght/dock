import assert from "node:assert/strict";
import { test } from "node:test";

// exportVideo.ts 引 Excalidraw / mediabunny（要浏览器），这里只测断行单位：从源码里取同一个正则。
import { readFileSync } from "node:fs";
const src = readFileSync(new URL("../src/exportVideo.ts", import.meta.url), "utf8");
const re = new RegExp(src.match(/return text\.match\(\/(.*)\/g\)/)![1], "g");
const units = (t: string) => t.match(re) ?? [t];

test("caption wrap units keep the space between Chinese and Latin words", () => {
  assert.equal(units("你在 Dock 里提问").join(""), "你在 Dock 里提问");
  assert.equal(units("温度 T 调高").join(""), "温度 T 调高");
  assert.deepEqual(units("你在 Dock"), ["你", "在", " Dock"]);
});
