// 一个会话的画面只有一路：谁在用、谁让着。
// 原缺陷：工位每演到网页 / 桌面就重新开一路，把右侧面板里正在看、正在操作的画面顶掉。
import assert from "node:assert/strict";
import { test } from "node:test";
import { joinLease } from "../src/dock/viewLease.ts";

function party() {
  const client = {};
  const held: Record<string, boolean> = {};
  return { held, join: (name: string, background = false, key = "s1") => joinLease(client, key, (h) => (held[name] = h), background) };
}

test("后挂上的用，走了还给前面那个", () => {
  const { held, join } = party();
  join("panel");
  const leave = join("card");
  assert.deepEqual(held, { panel: false, card: true });
  leave();
  assert.equal(held.panel, true);
});
test("工位一直让着：面板开着时它来来回回，面板的画面都不动", () => {
  const { held, join } = party();
  join("panel");
  for (let i = 0; i < 3; i++) {
    const leave = join("station", true);
    assert.deepEqual(held, { panel: true, station: false });
    leave();
    assert.equal(held.panel, true);
  }
});
test("工位先开着：面板一来就让，面板关了再接回来", () => {
  const { held, join } = party();
  join("station", true);
  assert.equal(held.station, true);
  const leave = join("panel");
  assert.deepEqual(held, { station: false, panel: true });
  leave();
  assert.equal(held.station, true);
});
test("浏览器和桌面、不同会话各排各的", () => {
  const { held, join } = party();
  join("web");
  join("desk", false, "s1\ndesktop");
  join("other", true, "s2");
  assert.deepEqual(held, { web: true, desk: true, other: true });
});
