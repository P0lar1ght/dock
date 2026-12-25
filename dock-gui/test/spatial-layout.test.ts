// Spatial 画布的摆放：定过位的卡片不许自己动。
// 原缺陷：没拖过的卡片每次重画都按会话列表现算位置，点开一个关着的会话（它排到列表最前）
// 整排卡片就换位，双击的第二下点到别的会话上。

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  AGENT_GAP,
  AGENT_H,
  AGENT_W,
  BROWSER_H,
  BROWSER_W,
  CARD_H,
  CARD_W,
  cardNeed,
  fillLayout,
  freeForks,
  growCards,
  LANE_X_GAP,
  LABEL_H,
  needOf,
  nearestFree,
  readingOrder,
  reseat,
  resizeTo,
  settle,
  spotFor,
  takenRects,
  tidyAll,
  tidySelection,
  TODO_W,
  type Layout,
  type Rect,
  type SettleCard,
} from "../src/features/spatial-workspace/layout.ts";

const SIZE = { w: CARD_W, h: CARD_H };
const card = (key: string, blocks: SettleCard["blocks"] = []): SettleCard => ({ key, need: cardNeed(SIZE), blocks });
const TODOS = { id: "todos", rect: { x: CARD_W + LANE_X_GAP, y: 0, w: TODO_W, h: 190 } };
const agent = (i: number) => ({ id: `agent#${i}`, rect: { x: i * (AGENT_W + 12), y: CARD_H + AGENT_GAP, w: AGENT_W, h: AGENT_H } });
const BROWSER = { id: "app:browser:browser", rect: { x: CARD_W + LANE_X_GAP + TODO_W + 44, y: 0, w: BROWSER_W, h: BROWSER_H } };
const at = (l: Layout) => Object.fromEntries(Object.entries(l).map(([k, v]) => [k, `${v.x},${v.y}`]));
const overlaps = (rs: Rect[]) => {
  let n = 0;
  rs.forEach((a, i) => rs.slice(i + 1).forEach((b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h && n++));
  return n;
};

test("列表换了顺序（点开关着的会话），已经在画布上的卡片一张都不动", () => {
  const first = settle(["s1", "s2", "s3", "s4", "s5", "s6"].map((k) => card(k)), {});
  const again = settle(["s5", "s1", "s4", "s3", "s6", "s2"].map((k) => card(k)), first);
  assert.equal(again, first);
});

test("会话长出 TODO、子代理、浏览器卡，别的会话不动，也没有东西压在一起", () => {
  const keys = ["s1", "s2", "s3", "s4", "s5", "s6", "s7"];
  const first = settle(keys.map((k) => card(k)), {});
  let cards = keys.map((k) => card(k));
  let layout = first;
  for (const [k, blocks] of [
    ["s1", [TODOS]],
    ["s1", [TODOS, agent(0), agent(1), agent(2)]],
    ["s2", [BROWSER]],
    ["s1", [TODOS, agent(0), agent(1), agent(2), BROWSER]],
    ["s4", [TODOS, agent(0)]],
  ] as const) {
    cards = cards.map((c) => (c.key === k ? card(k, [...blocks]) : c));
    const next = settle(cards, layout);
    // 之前定过的分叉也不许动。
    for (const key of keys) for (const [id, xy] of Object.entries(layout[key].forks ?? {})) assert.deepEqual(next[key].forks![id], xy);
    layout = next;
  }
  assert.deepEqual(at(layout), at(first));
  assert.equal(overlaps(takenRects(cards, layout)), 0);
});

test("TODO 默认就在会话右边：旁边那张卡给它留了地方", () => {
  const layout = settle([card("s1", [TODOS]), card("s2", [TODOS])], {});
  assert.deepEqual(layout.s1.forks!.todos, { x: TODOS.rect.x, y: 0 });
  assert.deepEqual(layout.s2.forks!.todos, { x: TODOS.rect.x, y: 0 });
});

test("后来的会话不压已有的卡、分叉和便签", () => {
  const cards = [card("s1", [TODOS, agent(0), agent(1)]), card("s2", [BROWSER])];
  const note = { x: 1500, y: 0, w: 220, h: 160 };
  const layout = settle([...cards, card("s3")], settle(cards, {}, [note]), [note]);
  assert.equal(overlaps(takenRects([...cards, card("s3")], layout, [note])), 0);
});

test("新会话放在指定的地方；那里有东西就放旁边最近的空位", () => {
  assert.deepEqual(spotFor({ x: 5000, y: 3000 }, SIZE, []), { x: 5000, y: 3000 });
  const busy: Rect = { x: 4900, y: 2900, w: 400, h: 400 };
  const p = spotFor({ x: 5000, y: 3000 }, SIZE, [busy]);
  assert.equal(overlaps([busy, { x: p.x, y: p.y - LABEL_H, w: CARD_W, h: CARD_H + LABEL_H }]), 0);
  assert.ok(Math.hypot(p.x - 5000, p.y - 3000) < 700);
});

test("nearestFree：想要的位置空着就原样用，被占了取最近的一边", () => {
  const box: Rect = { x: 0, y: 0, w: 100, h: 100 };
  assert.deepEqual(nearestFree({ x: 200, y: 0 }, { w: 50, h: 50 }, [box], 10), { x: 200, y: 0 });
  assert.deepEqual(nearestFree({ x: 90, y: 20 }, { w: 50, h: 50 }, [box], 10), { x: 110, y: 20 });
});

test("撤销回到更早的摆放时，中间自动定好的位置留着", () => {
  const old: Layout = { s1: { x: 0, y: 0 } };
  const cur: Layout = { s1: { x: 900, y: 0, forks: { todos: { x: CARD_W + LANE_X_GAP, y: 0 } } }, s2: { x: 712, y: 0 } };
  assert.deepEqual(fillLayout(old, cur), { s1: { x: 0, y: 0, forks: { todos: { x: CARD_W + LANE_X_GAP, y: 0 } } }, s2: { x: 712, y: 0 } });
  assert.equal(fillLayout(cur, old), cur);
});

test("整理照现在的先后排，不调换谁；拉过的大小留着", () => {
  const messy: Layout = { b: { x: 900, y: 30 }, a: { x: 100, y: 0, w: 480, h: 300, forks: { todos: { x: 0, y: 500 } } }, c: { x: 0, y: 700 } };
  assert.deepEqual(readingOrder(["c", "b", "a"], messy), ["a", "b", "c"]);
  const next = tidyAll(["c", "b", "a"], messy, () => cardNeed(SIZE));
  assert.ok(next.a.x! < next.b.x! && next.b.x! < next.c.x!);
  assert.deepEqual([next.a.w, next.a.h, next.a.forks], [480, 300, undefined]);
});

test("一批新会话按行排；正在看某处时来的一张放在那旁边", () => {
  const placed = settle([card("s1"), card("s2")], {});
  assert.ok(placed.s2.x! >= CARD_W + LANE_X_GAP + TODO_W);
  assert.equal(placed.s1.y, placed.s2.y);
  const next = settle([card("s3"), card("s1"), card("s2")], placed, [], { x: 4000, y: 2000 });
  assert.deepEqual([next.s3.x, next.s3.y], [4000, 2000]);
  assert.deepEqual(at({ s1: next.s1, s2: next.s2 }), at(placed));
});

test("放回来的会话：原位空着回原位，被占了另找地方，别的不动", () => {
  const cards = [card("s1"), card("s2"), card("s3")];
  const layout: Layout = { s1: { x: 0, y: 0 }, s2: { x: 712, y: 0 }, s3: { x: 100, y: 40, w: 400, h: 260 } };
  assert.equal(reseat(cards, layout, ["s2"]), layout);
  const next = settle(cards, reseat(cards, layout, ["s3"]));
  assert.deepEqual([next.s1, next.s2], [layout.s1, layout.s2]);
  assert.deepEqual([next.s3.w, next.s3.h], [400, 260]);
  assert.equal(overlaps(takenRects(cards, next)), 0);
});

test("拉大会话：分叉跟着边走，压住的邻居让开，没有东西压在一起", () => {
  const cards = [card("s1", [TODOS, agent(0)]), card("s2", [TODOS]), card("s3")];
  const layout = settle(cards, {});
  const next = resizeTo(cards, layout, "s1", { x: 0, y: 0, w: 520, h: 300 });
  assert.deepEqual(next.s1.forks!.todos, { x: 520 + LANE_X_GAP, y: 0 });
  assert.ok(next.s2.x! > layout.s2.x!);
  const settled = settle(cards, next);
  assert.equal(overlaps(takenRects(cards, settled)), 0);
});

test("整理后分叉都在默认位置：地方按整组的大小留", () => {
  const blocks = [TODOS, agent(0), agent(1), BROWSER];
  const cards = [card("s1", blocks), card("s2", blocks), card("s3")].map((c) => ({ ...c, need: needOf(SIZE, c.blocks) }));
  const keys = cards.map((c) => c.key);
  const need = (k: string) => cards.find((c) => c.key === k)!.need;
  const next = settle(cards, tidyAll(keys, settle(cards, {}), need));
  for (const k of ["s1", "s2"]) assert.deepEqual(next[k].forks!.todos, { x: TODOS.rect.x, y: 0 });
  assert.equal(overlaps(takenRects(cards, next)), 0);
});

test("往下拉大：下面那张连同上沿的短名一起让开", () => {
  const cards = [card("s1"), card("s3")];
  const layout: Layout = { s1: { x: 0, y: 0 }, s3: { x: 0, y: CARD_H + LABEL_H + 20 } };
  const next = resizeTo(cards, layout, "s1", { x: 0, y: 0, w: CARD_W, h: CARD_H + 40 });
  assert.equal(overlaps(takenRects(cards, next)), 0);
});
test("会话卡变大（只有气泡 → 工位）：老的摆放里会话不动，分叉重新找地方，也不互相压", () => {
  // 老的间距：一排里两张隔 616 + 96，上下两排隔 192 + 80；挨着放的上下隔 264。
  const old: Layout = {
    a: { x: 0, y: 0, forks: { todos: { x: 384, y: 0 } } },
    b: { x: 712, y: 0, forks: { todos: { x: 384, y: 0 } } },
    c: { x: 0, y: 272 },
    d: { x: 712, y: 264 },
    big: { x: 1500, y: 0, w: 520, h: 300, forks: { todos: { x: 584, y: 0 } } },
  };
  const id = (k: string) => `local\n${k}`;
  const layout: Layout = Object.fromEntries(Object.entries(old).map(([k, v]) => [id(k), v]));
  const web = (k: string) => `${id(k)}\napp:browser:browser`;
  const grown = growCards(layout, { [web("a")]: { x: 660, y: 10, w: 560, h: 400 }, [web("big")]: { x: 660, y: 10 } });
  for (const k of Object.keys(layout)) assert.deepEqual([grown.layout[k].x, grown.layout[k].y], [layout[k].x, layout[k].y]);
  // 自己拖过的分叉跟着卡片的边平移；拉过大小的会话什么都不用换。
  assert.equal(grown.branches[web("a")].x, 660 + CARD_W - 320);
  assert.deepEqual(grown.branches[web("big")], { x: 660, y: 10 });
  assert.deepEqual(grown.layout[id("big")], layout[id("big")]);
  const cards = Object.keys(layout).map((k) => card(k, [TODOS]));
  assert.equal(overlaps(takenRects(cards, settle(cards, grown.layout))), 0);
});
test("新老版本来回切：老版本又把分叉存在工位里面，打开时让它重新找地方", () => {
  const layout: Layout = { a: { x: 0, y: 0, forks: { todos: { x: 384, y: 0 }, "agent#0": { x: 0, y: CARD_H + AGENT_GAP } } }, b: { x: 900, y: 0, forks: { todos: { x: CARD_W + LANE_X_GAP, y: 0 } } } };
  const next = freeForks(layout);
  assert.deepEqual(Object.keys(next.a.forks!), ["agent#0"]);
  assert.equal(next.b, layout.b);
  assert.equal(freeForks(next), next);
});
test("只整理选中的：没选中的不动，也不压上去", () => {
  const cards = [card("a", [TODOS]), card("b"), card("c", [TODOS])];
  const layout: Layout = { a: { x: 0, y: 0 }, b: { x: 60, y: 90 }, c: { x: 700, y: 20, forks: { todos: { x: CARD_W + LANE_X_GAP, y: 0 } } } };
  const others = takenRects(cards.filter((c) => c.key === "c"), layout);
  const next = settle(cards, tidySelection(["a", "b"], layout, () => cardNeed(SIZE), others));
  assert.equal(next.c, layout.c);
  assert.equal(overlaps(takenRects(cards, next)), 0);
});

test("几十个会话各带一堆分叉，一次定完也没有东西压在一起", () => {
  const cards = Array.from({ length: 40 }, (_, i) => card(`s${i}`, [TODOS, agent(0), agent(1), agent(2), BROWSER]));
  assert.equal(overlaps(takenRects(cards, settle(cards, {}))), 0);
});

test("新会话不占别人给 TODO 留的那一列", () => {
  const placed = settle([card("s1")], {});
  const next = settle([card("s1"), card("s2")], placed, [], { x: CARD_W + 60, y: 0 });
  const later = settle([card("s1", [TODOS]), card("s2")], next);
  assert.deepEqual(later.s1.forks!.todos, { x: TODOS.rect.x, y: 0 });
});
