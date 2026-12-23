import assert from "node:assert/strict";
import { test } from "node:test";
import { filmName, limitedRange } from "../src/exportVideo.ts";
import { level, loudness } from "../src/loudness.ts";
import { wrapUnits } from "../src/stage.ts";
import type { TraceStep } from "../src/timeline.ts";

test("caption wrap units keep the space between Chinese and Latin words", () => {
  assert.equal(wrapUnits("你在 Dock 里提问").join(""), "你在 Dock 里提问");
  assert.equal(wrapUnits("温度 T 调高").join(""), "温度 T 调高");
  assert.deepEqual(wrapUnits("你在 Dock"), ["你", "在", " Dock"]);
});

const sine = (amp: number, seconds = 3) => Float32Array.from({ length: 48_000 * seconds }, (_, i) => amp * Math.sin((2 * Math.PI * 997 * i) / 48_000));

test("loudness matches the BS.1770 reference: a full-scale 997 Hz sine in one channel is -3.01 LUFS", () => {
  assert.ok(Math.abs(loudness([sine(1), new Float32Array(48_000 * 3)]) + 3.01) < 0.05);
  assert.equal(loudness([new Float32Array(48_000)]), -Infinity);
});

test("a quiet mix comes up to the same level as a loud one, without clipping", () => {
  const quiet = [sine(0.02), sine(0.02)];
  level(quiet);
  assert.ok(Math.abs(loudness(quiet) + 17) < 0.05);
  // 轻的一段里有一声很响的：以不破音为限。
  const spiky = [sine(0.02), sine(0.02)];
  spiky[0][100] = 0.9;
  level(spiky);
  assert.ok(spiky[0].every((v) => Math.abs(v) <= 0.961));
  const silent = [new Float32Array(48_000)];
  level(silent);
  assert.ok(silent[0].every((v) => v === 0));
});

test("the exported file is marked limited range, whatever the encoder reports", () => {
  const description = new Uint8Array([1]);
  const meta = { decoderConfig: { codec: "avc1.42001f", description, colorSpace: { primaries: "bt709", transfer: "iec61966-2-1", matrix: "bt709", fullRange: true } } } as unknown as EncodedVideoChunkMetadata;
  limitedRange(meta);
  assert.deepEqual(meta.decoderConfig, { codec: "avc1.42001f", description, colorSpace: { primaries: "bt709", transfer: "iec61966-2-1", matrix: "bt709", fullRange: false } });
  limitedRange(undefined);
  const bare = {} as EncodedVideoChunkMetadata;
  limitedRange(bare);
  assert.deepEqual(bare, {});
});

test("the exported file is named after the film: big title, then the first scene, then the page", () => {
  const step = (more: object) => ({ runId: "r", targetRev: 1, step: 1, total: 1, ...more }) as TraceStep;
  const scene = step({ scene: { id: "s", title: "漏掉的数量", x: 0, y: 0, width: 1, height: 1 }, beats: [] });
  const title = step({ beats: [{ op: "title", setPending: [{ text: "网页：怎么/来的?\n" }] }] });
  assert.equal(filmName([scene, title], "画布 1"), "网页：怎么 来的.mp4");
  assert.equal(filmName([scene], "画布 1"), "漏掉的数量.mp4");
  assert.equal(filmName([step({})], "画布 1"), "画布 1.mp4");
  assert.equal(filmName([], "///"), "讲解.mp4");
  assert.equal([...filmName([], "👨‍🍳长".repeat(60))].length, 64);
});
