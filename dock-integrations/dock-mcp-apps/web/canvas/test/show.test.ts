import assert from "node:assert/strict";
import { test } from "node:test";
import { BACKDROP_NAMES, backdropFloor, PROP_NAMES, ROLE_NAMES } from "dock-core/sketch";
import { actorSvg, backdropSvg, propSvg, svgUrl } from "../src/actors.ts";
import { Host } from "../src/host.ts";
import { inkRun } from "../src/inkIn.ts";
import { inBubble } from "../src/show.ts";
import { nameShifts } from "../src/stage.ts";
import { buildTimeline, cameraAt, resolveCamera, type El, type TraceStep } from "../src/timeline.ts";

const VIEW = { width: 1280, height: 720, pad: { top: 20, right: 24, bottom: 78, left: 24 } };
const box = (id: string, x: number, y: number, width = 160, height = 90) => ({ type: "rectangle", id, x, y, width, height, version: 1, opacity: 100, seed: 7, strokeColor: "#1e1e1e", backgroundColor: "transparent", strokeWidth: 2, roughness: 1 }) as unknown as El;
const actor = (id: string, x: number, y: number) => ({ type: "image", id, x, y, width: 247, height: 418, version: 1, opacity: 100, customData: { dockActor: { role: "me" } } }) as unknown as El;
const room = { id: "s1", backdrop: "room", x: 0, y: 0, width: 1600, height: 900 };
const step = (n: number, say: string, set: El[], more: Partial<TraceStep> = {}): TraceStep => ({ v: 2, runId: "r", targetRev: 1, step: n, total: 2, say, beats: [{ op: "edit", set }], ...more });
const play = (run: TraceStep[], open = false) => {
  const tl = buildTimeline(run, () => []);
  const segs = resolveCamera(tl, VIEW);
  return { tl, host: new Host(tl, segs, VIEW, open) };
};
const film = [
  step(1, "小猫站在左边，等着什么。", [actor("cat", 200, 382)], { scene: room, base: { elements: [], pending: [] } }),
  step(2, "它在墙上挂了一块高高的牌子。", [box("sign", 700, 60, 300, 120)]),
];

test("the host never floats: feet on the ground, or on a ladder while drawing up high", () => {
  const { tl, host } = play(film);
  let climbed = 0;
  let walked = false;
  for (let t = 0.6; t < tl.steps[1].end; t += 1 / 30) {
    const h = host.at(t, t, null);
    if (!h) continue;
    walked = true;
    const lift = h.floor! - h.y;
    assert.ok(lift > -8 * h.k, `t=${t.toFixed(2)} 陷进地里了：${lift}`);
    if (lift > 40 * h.k) {
      climbed = Math.max(climbed, lift);
      const near = tl.pens.some((p) => t > p.t0 - 0.4 && t < p.t1 + 0.9);
      assert.ok(near, `t=${t.toFixed(2)} 没在画却悬着 ${lift}`);
    }
  }
  assert.ok(walked, "主持出过场");
  assert.ok(climbed > 100, "高处的牌子是踩着梯子画的");
  assert.ok(backdropFloor("room") > 700);
});

test("the pen tip the host holds is the pen that draws", () => {
  const { tl, host } = play(film);
  const pen = tl.pens.find((p) => p.el.id === "sign")!;
  for (const u of [0.2, 0.5, 0.8]) {
    const t = pen.t0 + (pen.t1 - pen.t0) * u;
    const h = host.at(t, t, null)!;
    assert.ok(h.tip, "正在画就有笔尖");
    const at = host.tip(t)!;
    assert.ok(Math.hypot(h.tip!.x - at.x, h.tip!.y - at.y) < 1);
    // 手够得着：人离笔尖不远。
    assert.ok(Math.hypot(h.x - at.x, h.y - at.y) < 330 * h.k, `离笔尖 ${Math.hypot(h.x - at.x, h.y - at.y)}`);
  }
});

test("while the script is still being written the host waits and thinks instead of bowing out", () => {
  const { tl, host } = play(film, true);
  const end = tl.steps[1].end;
  const h = host.at(end, end + 3, null, 3)!;
  assert.equal(h.state.pose, "think");
  assert.ok(host.at(tl.duration + 2, tl.duration + 2, null), "没写完不退场");
  // 写长了：新的一份从原地接着走，不闪。
  const next = play([...film, step(3, "然后又来了一只狗，也站在这里。", [actor("dog", 1100, 382)])], true).host;
  next.follow(host, end, end);
  const [a, b] = [host.at(end, end, null)!, next.at(end, end, null)!];
  assert.ok(Math.hypot(a.x - b.x, a.y - b.y) < 3, `跳了 ${Math.hypot(a.x - b.x, a.y - b.y)}`);
});

test("direct edits are inked in: only what is new, things before the lines between them", () => {
  const a = box("a", 0, 0);
  const b = box("b", 400, 0);
  const label = { ...box("b-label", 410, 10), type: "text", containerId: "b", text: "B" } as unknown as El;
  const arrow = { ...box("e", 170, 40, 220, 0), type: "arrow", points: [[0, 0], [220, 0]] } as unknown as El;
  const run = inkRun([a], [a, arrow, b, label])!;
  assert.deepEqual(run[0].beats!.map((x) => x.set!.map((e) => e.id)), [["b", "b-label"], ["e"]]);
  assert.deepEqual(run[0].base!.elements.map((e) => e.id), ["a"]);
  assert.equal(inkRun([a], [{ ...a, x: 30 } as El]), null, "只是挪了位置：不演");
  assert.equal(inkRun([], Array.from({ length: 200 }, (_, i) => box(`n${i}`, i * 10, 0))), null, "整板导入不演");
});

test("每一张布景、每个人、每样东西都能变成图片文件", () => {
  // 村子的布景曾经因为 SVG 太大，编码时撑爆调用栈，整条片子出不来。
  const check = (name: string, svg: string) => {
    const url = svgUrl(svg);
    assert.equal(Buffer.from(url.slice(url.indexOf(",") + 1), "base64").toString("utf8"), svg, name);
    assert.ok(!svg.includes("NaN"), name);
  };
  for (const b of BACKDROP_NAMES) check(b, backdropSvg(b));
  for (const role of ROLE_NAMES) check(role, actorSvg("a", { role }));
  for (const kind of PROP_NAMES) check(kind, propSvg("p", { kind, text: "标题", mood: "happy" }));
});

test("有人走过来，主持先让开；换场时脚不离地", () => {
  const sea = { id: "s2", backdrop: "sea", x: 1800, y: 0, width: 1600, height: 900 };
  const { tl, host } = play([
    step(1, "快递员站在左边等着出发，等了好一会儿。", [actor("c", 60, 382), box("w1", 420, 400, 300, 400), box("w2", 740, 400, 300, 400)], { scene: room, base: { elements: [], pending: [] } }),
    // 中间摆满了，主持只能歇在右边：正好是他要去的地方。
    { ...step(2, "他一路跑到了右边，把信送到。", []), beats: [{ op: "move", target: "c", at: 0.2, duration: 1.4, path: [[183, 591], [1330, 591]], set: [actor("c", 1207, 382)] }] as never },
    step(3, "换到了海边，地面低了一截，大家吹吹风。", [], { scene: sea as never }),
  ]);
  const cams = resolveCamera(tl, VIEW);
  let seen = 0;
  for (let t = 0.6; t < tl.duration - 0.2; t += 1 / 15) {
    const h = host.at(t, t, null);
    if (!h || h.tip || tl.pens.some((p) => t > p.t0 - 0.5 && t < p.t1 + 1)) continue;
    seen++;
    assert.ok(Math.abs(h.floor! - h.y) < 2, `t=${t.toFixed(2)} 脚离地 ${h.floor! - h.y}`);
    const cam = cameraAt(cams, t);
    const frame = tl.frameAt(t);
    if (frame.live.get("c")?.actor?.walk) continue; // 从身边跑过去不算
    const c = frame.elements.find((e) => e.id === "c")!;
    const x = (c.x + c.width / 2 - cam.cx) * cam.zoom + VIEW.width / 2;
    assert.ok(Math.abs(h.x - x) > 60 * h.k, `t=${t.toFixed(2)} 和快递员叠在一起：${h.x} / ${x}`);
  }
  assert.ok(seen > 40, "看到了主持");
});

test("站近了，脚下的名字错开一行，不叠在一起", () => {
  const name = (id: string, x: number, width: number) => ({ type: "text", id: `${id}__name`, x, y: 812, width, height: 42, text: id }) as unknown as El;
  assert.equal(nameShifts([name("a", 100, 120), name("b", 400, 120)]).size, 0);
  const near = nameShifts([name("a", 100, 200), name("b", 250, 200), name("c", 520, 90)]);
  assert.deepEqual([...near], [["b__name", 42]]);
  // 三个挨着：中间的让，右边的回到第一行，不越让越低。
  const three = nameShifts([name("a", 100, 200), name("b", 250, 200), name("c", 400, 200)]);
  assert.deepEqual([...three.keys()], ["b__name"]);
});

test("台上没空地了，主持从底边探头也不站在字幕里", () => {
  const at = (id: string, x: number) => ({ ...actor(id, x - 168, 330), width: 336, height: 476 }) as El;
  const say = "可它还不知道，要找的那台电脑住在哪儿呢";
  const { tl, host } = play([
    step(1, "两个人都到齐了。", [at("a", 370), at("b", 1230)], { scene: room, base: { elements: [], pending: [] } }),
    step(2, say, [at("c", 800)]),
  ]);
  const half = ([...say].length * VIEW.height * 0.037) / 2;
  let peeked = 0;
  for (let t = tl.steps[1].start; t < tl.steps[1].end; t += 0.1) {
    const h = host.at(t, t, null);
    if (!h || h.tip || h.y < VIEW.height + 60 * h.k) continue;
    peeked++;
    const gap = Math.abs(h.x - VIEW.width / 2) - half - 36 * h.k;
    assert.ok(gap > 0, `t=${t.toFixed(1)} 站进字幕里 ${(-gap).toFixed(0)}px`);
  }
  assert.ok(peeked > 5, `这场戏得真的探头才算数：${peeked}`);
});

test("赶路时从人身后绕过去，画画时在最前面", () => {
  const at = (id: string, x: number) => actor(id, x - 123, 382);
  const { tl, host } = play([
    step(1, "左边有一个人。", [at("a", 300)], { scene: room, base: { elements: [], pending: [] } }),
    step(2, "中间又来了一个人，他站着听。", [at("b", 800)]),
    step(3, "最右边还有一台机器。", [box("srv", 1250, 500, 200, 280)]),
  ]);
  const segs = resolveCamera(tl, VIEW);
  let crossed = 0;
  for (let t = 0; t < tl.duration; t += 1 / 30) {
    const h = host.at(t, t, null);
    if (!h) continue;
    if (h.tip) assert.ok(!h.behind, `t=${t.toFixed(2)} 在画画却躲在人后面`);
    if (h.tip || h.floor! - h.y > 8 * h.k || h.state.pose !== "run") continue;
    const cam = cameraAt(segs, t);
    for (const e of tl.frameAt(t).elements.filter((q) => q.id === "a" || q.id === "b")) {
      const x = (e.x + e.width / 2 - cam.cx) * cam.zoom + VIEW.width / 2;
      if (Math.abs(x - h.x) > 20) continue;
      crossed++;
      assert.ok(h.behind, `t=${t.toFixed(2)} 从 ${e.id} 脸前穿过去了`);
    }
  }
  assert.ok(crossed > 0, "这场戏里他得真的路过谁");
});

test("说话的人说到一半退场，剩下的半句改走字幕，关掉声音也不缺话", () => {
  const { tl } = play([
    film[0],
    { ...step(2, "明年开始，我也能赚钱啦，回头见。", []), who: "cat", beats: [{ op: "exit", at: "赚钱", exit: "poof", drop: ["cat"] }] } as TraceStep,
  ]);
  const at = (t: number) => inBubble(tl, tl.frameAt(t));
  const { start, end } = tl.steps[1];
  assert.equal(at(start + 0.2), true);
  assert.equal(at(end - 0.1), false);
  assert.equal(inBubble(tl, tl.frameAt(tl.steps[0].end - 0.1)), false, "主持说的一直走字幕");
});

test("说话的人站在别的场景里，气泡在镜头外：这一步走字幕", () => {
  const lab = { ...room, id: "s2", backdrop: "lab", x: 1800 };
  const { tl } = play([
    { ...film[0], who: "cat" },
    step(2, "通缉令只认这张脸，流感疫苗每年都要更新。", [actor("other", 2300, 382)], { scene: lab, who: "cat" }),
    step(3, "我站在这儿说。", [], { who: "other" }),
  ]);
  const during = (i: number) => (tl.steps[i].start + tl.steps[i].end) / 2;
  assert.deepEqual([0, 1, 2].map((i) => inBubble(tl, tl.frameAt(during(i)))), [true, false, true]);
});

test("梯子架在谁跟前，主持连人带梯子都在他身后，不挡脸", () => {
  const cast = [actor("kid", 520, 382)];
  const { tl, host } = play([
    step(1, "小满抬头看着天。", cast, { scene: room, base: { elements: [], pending: [] } }),
    step(2, "他想知道一件事，写在最上面。", [box("title", 480, 70, 420, 110)]),
  ]);
  const segs = resolveCamera(tl, VIEW);
  let hid = 0;
  for (let t = 0; t < tl.duration; t += 1 / 30) {
    const h = host.at(t, t, null);
    if (!h || h.floor! - h.y < 60 * h.k) continue;
    const cam = cameraAt(segs, t);
    const [l, r] = [520 + 70, 520 + 177].map((x) => (x - cam.cx) * cam.zoom + VIEW.width / 2);
    if (h.x < l || h.x > r) continue;
    hid++;
    assert.ok(h.behind, `t=${t.toFixed(2)} 站在梯子上挡着小满`);
  }
  assert.ok(hid > 0, "这场戏里梯子得真的架在他跟前");
});

test("这一场放过太阳，布景自带的从第一格起就让位", () => {
  const sun = { type: "image", id: "sun", x: 900, y: 300, width: 200, height: 200, version: 1, opacity: 100, customData: { dockProp: { kind: "sun" } } } as unknown as El;
  const { tl } = play([film[0], step(2, "太阳出来了。", [sun])]);
  assert.ok(tl.placed("s1").has("sun"));
  assert.ok(!tl.placed("别的场").has("sun"));
});
