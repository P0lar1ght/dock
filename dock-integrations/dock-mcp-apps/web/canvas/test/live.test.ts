import assert from "node:assert/strict";
import { test } from "node:test";

import type { El } from "../src/geometry.ts";
import { graphPositions, isLive, LIVE_PREFIX, livePlan, matchesPageQuery, stepsWritten } from "../src/live.ts";

const el = (o: Partial<El> & { id: string; type: string }): El => ({ x: 0, y: 0, width: 100, height: 50, ...o }) as El;

test("edit add：给了坐标照画，颜色 / 标签换成 Excalidraw 字段，id 带草稿前缀", () => {
  const plan = livePlan({ add: [{ type: "rectangle", id: "a", x: 10, y: 20, text: "登录", stroke: "#ff0000", fill: "#00ff00", strokeStyle: "dashed" }] }, true, []);
  assert.deepEqual(plan.skeletons, [
    {
      type: "rectangle",
      id: `${LIVE_PREFIX}a`,
      x: 10,
      y: 20,
      width: 180,
      height: 80,
      strokeColor: "#ff0000",
      backgroundColor: "#00ff00",
      fillStyle: "solid",
      strokeStyle: "dashed",
      label: { text: "登录" },
    },
  ]);
  assert.ok(isLive(plan.skeletons[0] as { id: string }));
  assert.deepEqual(plan.pointer, { x: 100, y: 60 });
  assert.equal(plan.status, "Agent 正在画 1 个图形…");
});

test("edit add：还在写时最后一项先不画", () => {
  const args = { add: [{ type: "ellipse", x: 0, y: 0 }, { type: "rect" }] };
  assert.equal(livePlan(args, false, []).skeletons.length, 1);
  // 写完了：认不出的类型照样不画（服务器会报错）。
  assert.equal(livePlan(args, true, []).skeletons.length, 1);
});

test("edit add：没给坐标照服务器 free_slot 排（空板从 100,100 起，下一个排在右边）", () => {
  const plan = livePlan({ add: [{ type: "rectangle" }, { type: "rectangle" }] }, true, []);
  assert.deepEqual(
    plan.skeletons.map((s) => [s.x, s.y]),
    [
      [100, 100],
      [400, 100],
    ],
  );
  // 已有内容：排在它右边 2×GAP。
  const beside = livePlan({ add: [{ type: "text", text: "hi" }] }, true, [el({ id: "b", type: "rectangle", x: 0, y: 40, width: 200, height: 80 })]);
  assert.deepEqual([beside.skeletons[0].x, beside.skeletons[0].y], [320, 40]);
  assert.equal(beside.skeletons[0].text, "hi");
});

test("edit add：箭头两端都给了、没给坐标，从边连到边", () => {
  const scene = [el({ id: "a", type: "rectangle", x: 0, y: 0, width: 100, height: 100 }), el({ id: "b", type: "rectangle", x: 300, y: 0, width: 100, height: 100 })];
  const plan = livePlan({ add: [{ type: "arrow", from: "a", to: "b" }] }, true, scene);
  const arrow = plan.skeletons[0];
  assert.equal(arrow.x, 108);
  assert.equal(arrow.y, 50);
  assert.deepEqual(arrow.points, [
    [0, 0],
    [184, 0],
  ]);
});

test("edit update / delete：指着要动的现有图形，不画草稿", () => {
  const scene = [el({ id: "a", type: "rectangle", x: 0, y: 0, width: 100, height: 100 }), el({ id: "b", type: "rectangle", x: 300, y: 0 })];
  const plan = livePlan({ delete: ["a", "nope"], update: [{ id: "b", text: "x" }] }, true, scene);
  assert.deepEqual(plan.targets, ["a", "b"]);
  assert.deepEqual(plan.pointer, { x: 350, y: 25 });
  assert.equal(plan.skeletons.length, 0);
  assert.equal(plan.status, "Agent 正在删 1 个、改 1 个图形…", "不存在的 id（nope）不算");
});

test("草稿和删掉的不算现有内容", () => {
  const scene = [el({ id: `${LIVE_PREFIX}x`, type: "rectangle", x: 0, y: 0 }), el({ id: "gone", type: "rectangle", x: 0, y: 0, isDeleted: true })];
  const plan = livePlan({ add: [{ type: "rectangle" }] }, true, scene);
  assert.deepEqual([plan.skeletons[0].x, plan.skeletons[0].y], [100, 100]);
});

test("graph：照服务器分层（a→b 两层），边从节点的边连到边", () => {
  const plan = livePlan(
    {
      nodes: [
        { id: "a", text: "开始" },
        { id: "b", type: "diamond" },
      ],
      edges: [{ from: "a", to: "b", text: "是" }],
    },
    true,
    [],
  );
  const [a, b, edge] = plan.skeletons;
  assert.deepEqual([a.x, a.y, a.width, a.height, a.label], [100, 100, 200, 80, { text: "开始" }]);
  // 带边标签时垂直间距自动放宽到 108，避免文字遮断短箭头
  assert.deepEqual([b.type, b.x, b.y], ["diamond", 100, 288]);
  assert.equal(edge.type, "arrow");
  assert.deepEqual(edge.label, { text: "是" });
  assert.equal(edge.x, 200);
  assert.equal(edge.y, 188);
  assert.equal(plan.status, "Agent 正在画流程图：2 个节点、1 条边");
});

test("graph：无标签边保持默认间距 80，且支持透传节点和边样式", () => {
  const plan = livePlan(
    {
      nodes: [
        { id: "a", fill: "#a5d8ff", roundness: "round", opacity: 35 },
        { id: "b" },
      ],
      edges: [{ from: "a", to: "b", strokeStyle: "dashed", endArrowhead: "none" }],
    },
    true,
    [],
  );
  const [a, b, edge] = plan.skeletons;
  assert.equal(a.backgroundColor, "#a5d8ff");
  assert.deepEqual(a.roundness, { type: 3 });
  assert.equal(a.opacity, 35);
  assert.equal(b.y, 260);
  assert.equal(edge.strokeStyle, "dashed");
  assert.equal(edge.endArrowhead, null);
});

test("graphPositions：回边不改层；row / grid 按实际宽度排", () => {
  const nodes = [
    { id: "a", w: 200, h: 80 },
    { id: "b", w: 100, h: 40 },
    { id: "c", w: 200, h: 80 },
  ];
  const cfg = { columns: 2, gapX: 60, gapY: 80, originX: 0, originY: 0 };
  assert.deepEqual(
    graphPositions(nodes, [{ from: "a", to: "b" }, { from: "b", to: "c" }, { from: "c", to: "a" }], { ...cfg, kind: "layered" }),
    [
      [0, 0],
      [0, 160],
      [0, 280],
    ],
  );
  assert.deepEqual(graphPositions(nodes, [], { ...cfg, kind: "row" }), [
    [0, 0],
    [260, 20],
    [420, 0],
  ]);
  assert.deepEqual(graphPositions(nodes, [], { ...cfg, kind: "grid" }), [
    [0, 0],
    [260, 20],
    [0, 160],
  ]);
});

test("排版类：按 ids 指着现有图形", () => {
  const scene = [el({ id: "a", type: "rectangle", x: 0, y: 0, width: 100, height: 100 }), el({ id: "b", type: "rectangle", x: 200, y: 0, width: 100, height: 100 })];
  const plan = livePlan({ ids: ["a", "b", "zz"], align: "top" }, true, scene);
  assert.deepEqual(plan.targets, ["a", "b"]);
  assert.deepEqual(plan.pointer, { x: 250, y: 50 });
  assert.equal(plan.status, "Agent 正在调整 2 个图形…");
  // 还在写：最后一个 id 可能没写完。
  assert.deepEqual(livePlan({ ids: ["a", "b"] }, false, scene).targets, ["a"]);
});

test("箭头端点还没写到：先不画（流程图先写 edges 再写 nodes 时不出现悬空箭头）", () => {
  // edges 写完、nodes 才写到第一个：两条边的另一端都还不认识。
  const graph = livePlan({ edges: [{ from: "a", to: "b" }, { from: "b", to: "c" }], nodes: [{ id: "a" }, { id: "b" }] }, false, []);
  assert.deepEqual(
    graph.skeletons.map((s) => s.type),
    ["rectangle"],
    "还在写：只画写完的节点 a，边都等两端齐了再画",
  );
  const done = livePlan({ edges: [{ from: "a", to: "b" }, { from: "b", to: "c" }], nodes: [{ id: "a" }, { id: "b" }] }, true, []);
  assert.deepEqual(
    done.skeletons.map((s) => s.type),
    ["rectangle", "rectangle", "arrow"],
    "写完了：c 不存在的那条边服务器也会拒，不画",
  );
  // edit 里引用了还没写到的图形的箭头同理。
  const edit = livePlan({ add: [{ type: "arrow", from: "x", to: "y" }] }, true, []);
  assert.equal(edit.skeletons.length, 0);
});

test("color 语义色简写：蓝/紫映射成成对边框与填充，显式 fill 可覆盖", () => {
  const plan = livePlan(
    {
      add: [
        { type: "rectangle", id: "a", color: "blue", x: 0, y: 0 },
        { type: "rectangle", id: "b", color: "violet", fill: "#ffffff", x: 300, y: 0 },
      ],
    },
    true,
    [],
  );
  assert.equal(plan.skeletons[0].strokeColor, "#1971c2");
  assert.equal(plan.skeletons[0].backgroundColor, "#a5d8ff");
  assert.equal(plan.skeletons[1].strokeColor, "#7048e8");
  assert.equal(plan.skeletons[1].backgroundColor, "#ffffff");
});

test("分步讲解写到一半：写完的几步先演，正在写的那步只给话", () => {
  const steps = [
    { say: "1. 放置客户端与网关", do: [{ op: "graph", nodes: [{ id: "c" }, { id: "g" }], edges: [{ from: "c", to: "g" }] }] },
    { say: "2. 追加数据库", do: [{ op: "edit", add: [{ type: "rectangle", id: "db" }, { type: "rectangle", id: "partial" }] }] },
  ];
  // 第 2 步还没写完：不送去试算，话先冒出来。
  assert.deepEqual(stepsWritten({ steps }, false), { done: [steps[0]], step: 2, say: "2. 追加数据库" });
  // 写完了：两步都演。
  assert.deepEqual(stepsWritten({ steps }, true), { done: steps, step: 2, say: "2. 追加数据库" });
  // 刚开始写、话还没写到、模型套了一层 item，都不报错。
  assert.deepEqual(stepsWritten({ steps: [{}] }, false), { done: [], step: 1, say: "" });
  assert.deepEqual(stepsWritten({ steps: { item: steps } }, true).done, steps);
  assert.deepEqual(stepsWritten({}, false), { done: [], step: 0, say: "" });
});

test("matchesPageQuery：识别跨页调用的 page id 与标题", () => {
  const pages = [
    { id: "main", title: "画布 1" },
    { id: "fsm", title: "状态机流程" },
  ];
  assert.equal(matchesPageQuery(undefined, "main", pages), true);
  assert.equal(matchesPageQuery("", "main", pages), true);
  assert.equal(matchesPageQuery("main", "main", pages), true);
  assert.equal(matchesPageQuery("画布 1", "main", pages), true);
  assert.equal(matchesPageQuery("fsm", "main", pages), false);
  assert.equal(matchesPageQuery("状态机流程", "main", pages), false);
});

test("stamp 草稿预览：edit 与 graph 按内置比例定位并支持流式连线", () => {
  const p = livePlan(
    {
      nodes: [
        { id: "u", stamp: "person/user", text: "用户" },
        { id: "k8s", stamp: "logo/kubernetes", text: "集群" },
      ],
      edges: [{ from: "u", to: "k8s", text: "HTTPS" }],
      layout: "row",
    },
    true,
    [],
  );
  assert.equal(p.skeletons.length, 3);
  const [u, k8s, arrow] = p.skeletons;
  assert.equal(u.id, `${LIVE_PREFIX}u`);
  // 火柴人图章现在是活的人物，还是 115 高。
  assert.equal(u.height, 115);
  assert.ok(u.width > 40 && u.width < 90);
  assert.equal(u.customData.dockActor.role, "me");
  assert.equal(k8s.id, `${LIVE_PREFIX}k8s`);
  assert.equal(k8s.width, 110);
  assert.equal(arrow.type, "arrow");
  assert.ok(String(k8s.label?.text).includes("logo/kubernetes"));
  assert.ok(arrow.x > u.x + u.width && arrow.x + arrow.width < k8s.x, "箭头在两个节点之间");
});

test("layered_lr：左到右分层排布并在有边标签时拉宽水平列距", () => {
  const p = livePlan(
    {
      nodes: [
        { id: "a", text: "A" },
        { id: "b1", text: "B1" },
        { id: "b2", text: "B2" },
        { id: "c", text: "C" },
      ],
      edges: [
        { from: "a", to: "b1", text: "HTTP" },
        { from: "a", to: "b2" },
        { from: "b1", to: "c" },
        { from: "b2", to: "c" },
      ],
      layout: "layered_lr",
    },
    true,
    [],
  );
  const byId = new Map(p.skeletons.map((s) => [s.id, s]));
  const a = byId.get(`${LIVE_PREFIX}a`)!;
  const b1 = byId.get(`${LIVE_PREFIX}b1`)!;
  const b2 = byId.get(`${LIVE_PREFIX}b2`)!;
  const c = byId.get(`${LIVE_PREFIX}c`)!;
  assert.equal(b1.x, b2.x);
  assert.ok(b2.y > b1.y + b1.height);
  assert.ok(b1.x - (a.x + a.width) >= 120);
  assert.ok(c.x - (b1.x + b1.width) >= 120);
});

test("a single-object add (as the skill examples write it) still draws a draft", () => {
  const plan = livePlan({ add: { type: "rectangle", id: "x", x: 0, y: 0 } }, true, []);
  assert.deepEqual(plan.skeletons.map((s) => s.id), [`${LIVE_PREFIX}x`], "单个对象当一项");
});

test("people and things: a figure stands on the point it was given, and is drawn as itself", () => {
  const p = livePlan({ add: [{ type: "actor", id: "a", role: "dev", pose: "type", x: 300, y: 400 }, { prop: "server", id: "s", x: 600, y: 400 }, { type: "prop", id: "bad", kind: "没有这个" }] }, true, []);
  assert.equal(p.skeletons.length, 2, "认不出的物件不画");
  const [a, s] = p.skeletons;
  assert.deepEqual([a.type, a.customData.dockActor], ["image", { role: "dev", pose: "type" }]);
  assert.deepEqual([a.x + a.width / 2, a.y + a.height], [300, 400], "给的是脚底中点");
  assert.deepEqual([s.customData.dockProp.kind, s.x + s.width / 2, s.y + s.height], ["server", 600, 400]);
});
