import assert from "node:assert/strict";
import { test } from "node:test";
import { wrapUnits } from "../src/stage.ts";

test("caption wrap units keep the space between Chinese and Latin words", () => {
  assert.equal(wrapUnits("你在 Dock 里提问").join(""), "你在 Dock 里提问");
  assert.equal(wrapUnits("温度 T 调高").join(""), "温度 T 调高");
  assert.deepEqual(wrapUnits("你在 Dock"), ["你", "在", " Dock"]);
});
