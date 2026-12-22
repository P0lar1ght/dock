// 把一个人画出来：骨架（pose）+ 表情（face）+ 装扮（roles）→ 笔画。
// 坐标：脚底中点是原点，身高约 200，默认朝右；`flip` 朝左。

import { C, INK, PAPER, Pen, clamp, mix, noise, rnd, type Mark, type Pt } from "./ink.ts";
import { drawFace, heart, star, type Face } from "./face.ts";
import type { HandShape, Posed } from "./pose.ts";
import type { Look } from "./roles.ts";

export interface ActorInput {
  look: Look;
  posed: Posed;
  face: Face;
  /** 眼睛往哪看（−1–1，画面坐标：右、下为正）。 */
  gaze?: Pt;
  talk?: number;
  t: number;
  flip?: boolean;
  /** 线条的 seed（活的人每秒换几次）。 */
  seed?: number;
  /** 手里的东西：在手的位置、按手的方向画。 */
  hold?: (p: Pen, hand: "a" | "b" | "both") => void;
  holdBoth?: boolean;
  /** 近侧的手在比划（挥手、挠头）：东西换到远侧那只手里拿着。 */
  holdFar?: boolean;
  still?: boolean;
  wink?: boolean;
}
/** 身上的几个点（画面坐标，含朝向）：气泡、笔、道具往这儿挂。 */
export interface Anchors { head: Pt; top: Pt; mouth: Pt; chest: Pt; handA: Pt; handB: Pt; foot: Pt; headR: number }
export interface ActorOut { marks: Mark[]; at: Anchors }

const HEAD = 36;
const ARM = 30;
const LEG = 30;
const deg = 180 / Math.PI;
const rot = ([x, y]: Pt, a: number): Pt => {
  const [c, s] = [Math.cos(a / deg), Math.sin(a / deg)];
  return [x * c - y * s, x * s + y * c];
};
const add = (a: Pt, b: Pt): Pt => [a[0] + b[0], a[1] + b[1]];

/** 两截骨头：起点、终点、往哪边弯（−1–1）→ 中间那个关节；够不着就把终点拉回来。 */
function limb(a: Pt, b: Pt, l: number, bend: number): { mid: Pt; end: Pt } {
  let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
  let d = Math.hypot(dx, dy) || 0.01;
  const max = l * 2 - 0.5;
  if (d > max) {
    dx *= max / d;
    dy *= max / d;
    d = max;
  }
  const h = -Math.sqrt(Math.max(0, l * l - (d / 2) ** 2)) * bend;
  return { mid: [a[0] + dx / 2 + (dy / d) * h, a[1] + dy / 2 - (dx / d) * h], end: [a[0] + dx, a[1] + dy] };
}

export function drawActor(input: ActorInput): ActorOut {
  const { look: L, posed, face, t, flip = false, still = false } = input;
  const r = posed.rig;
  const size = L.size;
  const dir = flip ? -1 : 1;
  const p = new Pen(input.seed ?? 1, 3, 0.85);
  const gaze: Pt = [(input.gaze?.[0] ?? 0) * dir, input.gaze?.[1] ?? 0];
  const breathe = still ? 0 : Math.sin(t * 2.1) * 0.9;
  const blink = still ? 0 : blinkAt(t, input.seed ?? 1);

  // —— 关节（自己的坐标）——
  const hip: Pt = [r.hipX, -r.hip];
  const chest = add(hip, rot([r.bend * 0.7, -52 - breathe], r.lean));
  const headC = add(chest, rot([r.turn * 3 + r.bend * 0.9, -41 + r.nod], r.lean * 0.55 + r.tilt * 0.25));
  const headRot = r.tilt + r.lean * 0.3;
  const shA = add(chest, rot([-15, 7 - r.shrug], r.lean));
  const shB = add(chest, rot([15, 7 - r.shrug], r.lean));
  const armA = limb(shA, add(chest, [r.ax, r.ay]), ARM, r.ae);
  const armB = limb(shB, add(chest, [r.bx, r.by]), ARM, r.be);
  const legA = limb(add(hip, [-8, 0]), [r.fax, -r.fay - 7], LEG, -r.ka);
  const legB = limb(add(hip, [8, 0]), [r.fbx, -r.fby - 7], LEG, -r.kb);

  const far = !!input.hold && !!input.holdFar && !input.holdBoth;
  const farArm = () => {
    if (far) p.at(armB.end[0], armB.end[1], () => input.hold!(p, "b"));
    arm(p, L, shB, armB.mid, armB.end, far ? "fist" : posed.handB);
  };
  const merged = L.kind === "ghost" || L.kind === "bug" || L.kind === "virus" || L.kind === "slime";
  const body = () => {
    if (merged) return blobBody(p, L, { hip, chest, headC, legA, legB, armA, armB, shA, shB, posed, face, gaze, blink, t, headRot, input });
    behind(p, L, chest, hip, headC, headRot, r.lean, t, still);
    if (!posed.front) farArm();
    leg(p, L, add(hip, [8, 0]), legB.mid, legB.end, r.fby);
    leg(p, L, add(hip, [-8, 0]), legA.mid, legA.end, r.fay);
    p.at(hip[0], hip[1], () => torso(p, L, t, still, Math.min(1, (r.hip - 20) / 38), r.fax, r.fbx), { rot: r.lean });
    p.at(headC[0], headC[1], () => head(p, L, face, gaze, input.talk ?? 0, blink, t, r.turn, !!input.wink), { rot: headRot });
    neckwear(p, L, chest, r.lean, t, still);
    if (posed.front) farArm();
    if (input.hold && !far) {
      const both = input.holdBoth;
      const at: Pt = both ? [(armA.end[0] + armB.end[0]) / 2, (armA.end[1] + armB.end[1]) / 2] : armA.end;
      p.at(at[0], at[1], () => input.hold!(p, both ? "both" : "a"));
    }
    arm(p, L, shA, armA.mid, armA.end, input.hold && !input.holdBoth && !far ? "fist" : posed.handA);
  };
  // 整个人：压扁、转、跳、翻面、大小。
  p.at(0, 0, () => p.at(r.x, r.y, () => p.at(0, -80, () => p.at(0, 80, body), { rot: r.rot }), { sx: 2 - r.sq, sy: r.sq }), { sx: dir * size, sy: size });

  const place = (q: Pt): Pt => {
    const a = rot([q[0], q[1] + 80], r.rot);
    return [(a[0] * (2 - r.sq) + r.x) * dir * size, ((a[1] - 80) * r.sq + r.y) * size];
  };
  return {
    marks: p.marks,
    at: {
      head: place(headC), top: place(add(headC, rot([0, -HEAD - 14 - hatRise(L)], headRot))), mouth: place(add(headC, rot([r.turn * 11, 17], headRot))),
      chest: place(chest), handA: place(armA.end), handB: place(armB.end), foot: [0, 0], headR: HEAD * size,
    },
  };
}

const hatRise = (L: Look) => ({ chef: 26, wizard: 46, crown: 12, party: 26, hardhat: 4, santa: 10, pirate: 12 } as Record<string, number>)[L.hat] ?? ({ rabbit: 34, robot: 14 } as Record<string, number>)[L.kind] ?? ({ tuft: 16, bun: 16, messy: 9 } as Record<string, number>)[L.hair] ?? 0;

/** 每隔两三秒眨一下，时刻由 seed 定。 */
export function blinkAt(t: number, seed: number): number {
  const slot = Math.floor(t / 2.7);
  const at = slot * 2.7 + 0.5 + rnd(slot * 3.1 + seed) * 1.7;
  const d = Math.abs(t - at);
  return d < 0.09 ? 1 - d / 0.09 : 0;
}

// ---- 四肢 ----

const furry = (L: Look) => L.kind !== "human" && L.kind !== "angel";

function arm(p: Pen, L: Look, a: Pt, mid: Pt, end: Pt, hand: HandShape): void {
  const bone = L.kind === "skeleton";
  const sleeve = L.kind === "robot" ? L.skin : L.top === "suit" || L.top === "coat" || L.top === "hoodie" || L.top === "sweater" || L.top === "robe" || L.top === "uniform" || L.top === "space" || L.top === "shirt" || L.top === "dress" ? L.color : L.top === "stripes" ? "#ffffff" : L.top === "overalls" || L.top === "vest" || L.top === "apron" ? L.color2 === "#ffffff" && L.top === "apron" ? "#ffffff" : L.color2 : L.color;
  const short = L.top === "tee" || L.top === "overalls" || L.top === "dress";
  const angle = Math.atan2(end[1] - mid[1], end[0] - mid[0]) * deg;
  if (bone) {
    p.tube([a, mid], 7, 6, { fill: L.skin, w: 2.6 });
    p.tube([mid, end], 6, 6, { fill: L.skin, w: 2.6 });
  } else if (short) {
    p.tube([a, mid, end], 11.5, 10, { fill: L.kind === "human" ? L.skin : L.skin });
    const cuff: Pt = [mix(a[0], mid[0], 0.72), mix(a[1], mid[1], 0.72)];
    p.tube([a, cuff], 15.5, 17, { fill: sleeve });
  } else {
    p.tube([a, mid, end], 15, L.top === "robe" ? 22 : 13, { fill: sleeve });
    if (L.kind === "robot") p.ellipse(mid[0], mid[1], 5, 5, { fill: C.grayD, w: 2 });
    if (L.top === "stripes")
      for (const [q, w, k] of [[a, mid, 0.55], [a, mid, 0.95], [mid, end, 0.35], [mid, end, 0.72]] as const) {
        const d = Math.hypot(w[0] - q[0], w[1] - q[1]) || 1;
        const n: Pt = [(-(w[1] - q[1]) / d) * 6, ((w[0] - q[0]) / d) * 6];
        const c: Pt = [mix(q[0], w[0], k), mix(q[1], w[1], k)];
        p.line([[c[0] - n[0], c[1] - n[1]], [c[0] + n[0], c[1] + n[1]]], { w: 4.2, ink: L.color, taper: 0 });
      }
  }
  p.at(end[0], end[1], () => drawHand(p, L, hand), { rot: angle });
}

/** 一只手：手腕在原点，朝 +x。 */
function drawHand(p: Pen, L: Look, shape: HandShape): void {
  const finger = (a: number, from: number, to: number, w: number): [Pt[], number, number] => [[[4 + Math.cos(a / deg) * from, Math.sin(a / deg) * from], [4 + Math.cos(a / deg) * to, Math.sin(a / deg) * to]], w, w * 0.92];
  const palmCap: [Pt[], number, number] = [[[2, 0], [7.5, 0]], 14, 15];
  const s = { fill: L.kind === "panda" ? "#495057" : L.top === "space" ? "#ffffff" : L.skin, w: 2.7, rough: 0.5 };
  if (L.kind === "robot") {
    p.arc(8, 0, 7, 40, 320, { w: 4.6, ink: "#868e96" });
    return;
  }
  if (shape === "open") p.tubes([palmCap, finger(-30, 4, 15, 6.2), finger(0, 4, 17, 6.2), finger(30, 4, 15, 6.2), finger(-88, 2, 12, 6.2)], s);
  else if (shape === "point") {
    p.tubes([palmCap, [[[8, -3.5], [23, -4]], 6.4, 5.4]], s);
    p.curve([[7, 2], [12, 2.6], [13, 0]], { w: 1.8 });
  } else if (shape === "thumb") {
    p.tubes([palmCap, [[[5, -4], [6, -15]], 7, 6.4]], s);
    for (const y of [-1.6, 2.4]) p.curve([[8, y], [13.6, y + 0.4]], { w: 1.8 });
  } else if (shape === "fist") {
    p.tubes([[[[3, 0], [7.5, 0]], 15.5, 16]], s);
    p.curve([[9, -4.6], [12.4, -1.6], [10, 2.4]], { w: 1.8 });
  } else p.tubes([palmCap, [[[4, -4], [9, -6]], 6, 5]], s);
}

function leg(p: Pen, L: Look, a: Pt, mid: Pt, end: Pt, lift: number): void {
  const tilt = clamp(lift * 1.6, 0, 34);
  if (L.kind === "skeleton") {
    p.tube([a, mid], 7, 6, { fill: L.skin, w: 2.6 });
    p.tube([mid, end], 6, 6, { fill: L.skin, w: 2.6 });
  } else p.tube([a, mid, end], 18, 14, { fill: L.legs });
  if (L.kind === "robot") p.ellipse(mid[0], mid[1], 5, 5, { fill: C.grayD, w: 2 });
  p.at(end[0], end[1], () => p.blob([[-7.5, -3], [4, -5], [14, 1], [15, 6.5], [4, 7.4], [-8, 7]], { fill: L.shoes }), { rot: tilt });
}

// ---- 身子 ----

const TORSO: Pt[] = [[-15, -53], [0, -56], [15, -53], [21, -43], [19.5, -22], [19, 2], [10, 7], [0, 8], [-10, 7], [-19, 2], [-19.5, -22], [-21, -43]];

function torso(p: Pen, L: Look, t: number, still: boolean, tall: number, fa: number, fb: number): void {
  const flare = (len: number, wide: number, fill: string) => {
    const sway = still ? 0 : Math.sin(t * 2.3) * 1.2;
    const [l, rr] = [Math.min(fa, 0) * 0.35, Math.max(fb, 0) * 0.35];
    p.blob([[-17, -12], [17, -12], [wide * 0.8 + rr * 0.5, len * 0.4], [wide + rr + sway, len], [wide * 0.4, len + 3], [-wide * 0.4, len + 3], [-wide + l + sway, len], [-wide * 0.8 + l * 0.5, len * 0.4]], { fill });
  };
  const k = clamp(tall, 0.35, 1);
  switch (L.top) {
    case "dress":
      flare(27 * k, 27, L.color);
      break;
    case "robe":
      flare(41 * k, 27, L.color);
      break;
  }
  if (L.skirt && L.top !== "dress") flare(25 * k, 23, "#495057");
  if (L.kind === "robot") {
    p.rect(-21, -54, 42, 60, 9, { fill: L.color });
    p.rect(-12, -44, 24, 16, 4, { fill: PAPER, w: 2.2 });
    p.line([[-8, -36], [-3, -36], [0, -41], [3, -32], [6, -36], [9, -36]], { w: 1.9, ink: C.redD });
    for (const [i, c] of [L.color2, "#ff8787", "#69db7c"].entries()) p.dot(-8 + i * 8, -18, 2.7, (Math.floor(t * 2) + i) % 3 === 0 || still ? c : "#ced4da");
    return;
  }
  if (L.kind === "skeleton") {
    p.tube([[0, -54], [0, 2]], 6, 6, { fill: L.skin, w: 2.4 });
    for (const y of [-46, -36, -26]) p.curve([[-15, y + 3], [0, y - 2], [15, y + 3]], { w: 4, ink: INK });
    p.ellipse(0, 2, 13, 7, { fill: L.skin });
    return;
  }
  const main = L.top === "overalls" || L.top === "vest" ? L.color2 : L.top === "coat" || L.top === "suit" ? (L.top === "coat" ? L.color2 : "#ffffff") : L.top === "stripes" ? "#ffffff" : L.top === "apron" ? "#ffffff" : L.color;
  p.blob(TORSO, { fill: L.kind !== "human" && L.kind !== "angel" && L.top === "tee" ? L.color : main });
  const line = { w: 2, rough: 0.6 };
  switch (L.top) {
    case "hoodie":
      p.blob([[-14, -54], [0, -46], [14, -54], [8, -58], [-8, -58]], { fill: L.color });
      p.curve([[-11, -7], [-8, -18], [8, -18], [11, -7]], line);
      p.line([[-4, -46], [-5, -34]], { ...line, ink: PAPER, w: 2.6 });
      p.line([[4, -46], [5, -36]], { ...line, ink: PAPER, w: 2.6 });
      break;
    case "sweater":
      for (const y of [1, -45]) p.curve([[-18, y - 3], [0, y + 1], [18, y - 3]], line);
      for (let x = -12; x <= 12; x += 6) p.line([[x, 2], [x, 6]], { ...line, w: 1.5 });
      break;
    case "stripes":
      for (let y = -44; y < 4; y += 10) p.curve([[-19, y - 1], [0, y + 1.5], [19, y - 1]], { w: 4.6, ink: L.color, taper: 0 });
      p.blob(TORSO, {});
      break;
    case "shirt":
      p.line([[-8, -55], [0, -46], [8, -55]], line);
      p.line([[0, -46], [0, 6]], line);
      for (const y of [-34, -22, -10]) p.dot(3.4, y, 1.5);
      break;
    case "suit":
      p.blob([[-15, -53], [-7, -56], [-1, -26], [-2, 6], [-19, 3], [-20, -22], [-21, -43]], { fill: L.color });
      p.blob([[15, -53], [7, -56], [1, -26], [2, 6], [19, 3], [20, -22], [21, -43]], { fill: L.color });
      p.line([[-8, -54], [-11, -42], [-6, -40], [-1, -27]], line);
      p.line([[8, -54], [11, -42], [6, -40], [1, -27]], line);
      p.dot(4, -14, 1.8);
      break;
    case "coat":
      p.blob([[-15, -53], [-7, -56], [-4, -26], [-6, 16 * k + 6], [-23, 16 * k + 4], [-21, -22], [-21, -43]], { fill: L.color });
      p.blob([[15, -53], [7, -56], [4, -26], [6, 16 * k + 6], [23, 16 * k + 4], [21, -22], [21, -43]], { fill: L.color });
      p.line([[8, -54], [12, -42], [7, -38], [4, -27]], line);
      p.line([[-8, -54], [-12, -42], [-7, -38], [-4, -27]], line);
      p.rect(10, -12, 9, 9, 1, line);
      break;
    case "dress":
      p.curve([[-10, -55], [0, -47], [10, -55]], { ...line, ink: L.color2 === "#ffffff" ? INK : L.color2, w: 3 });
      p.curve([[-19, -13], [0, -9], [19, -13]], { ...line, w: 3, ink: L.color2 === "#ffffff" ? INK : L.color2 });
      break;
    case "apron":
      p.curve([[-9, -54], [-9, -40]], { ...line, w: 3, ink: L.color2 });
      p.curve([[9, -54], [9, -40]], { ...line, w: 3, ink: L.color2 });
      p.blob([[-12, -41], [12, -41], [17, -16], [17, 14 * k + 4], [-17, 14 * k + 4], [-17, -16]], { fill: L.color2 });
      p.curve([[-9, -10], [-8, 0], [8, 0], [9, -10], [-9, -10]], line);
      break;
    case "overalls":
      p.blob([[-13, -34], [13, -34], [15, -22], [20, -18], [19, 4], [0, 9], [-19, 4], [-20, -18], [-15, -22]], { fill: L.color });
      p.line([[-12, -53], [-10, -33]], { w: 5, ink: L.color, taper: 0 });
      p.line([[12, -53], [10, -33]], { w: 5, ink: L.color, taper: 0 });
      p.dot(-10, -32, 2.6, "#ffd43b");
      p.dot(10, -32, 2.6, "#ffd43b");
      p.rect(-7, -25, 14, 11, 2, line);
      break;
    case "uniform":
      p.line([[-8, -55], [0, -46], [8, -55]], line);
      p.line([[0, -46], [0, 0]], line);
      p.curve([[-19, -5], [0, -2], [19, -5]], { w: 5, taper: 0 });
      p.rect(-4, -7, 8, 7, 1, { fill: "#ffd43b", w: 1.8 });
      break;
    case "robe":
      p.line([[-9, -55], [0, -38], [9, -55]], { ...line, w: 4.4, ink: L.color2 });
      p.curve([[-19, -12], [0, -9], [19, -12]], { w: 5, taper: 0, ink: L.color2 });
      p.line([[0, -8], [0, 38 * k]], { ...line, w: 3.4, ink: L.color2 });
      break;
    case "vest":
      p.blob([[-15, -53], [-9, -56], [-4, -30], [-5, 6], [-19, 3], [-19.5, -22], [-20, -43]], { fill: L.color });
      p.blob([[15, -53], [9, -56], [4, -30], [5, 6], [19, 3], [19.5, -22], [20, -43]], { fill: L.color });
      break;
    case "space":
      p.curve([[-19, -4], [0, -1], [19, -4]], { w: 4, ink: L.color2, taper: 0 });
      p.rect(-11, -38, 22, 17, 3, { fill: "#dee2e6", w: 2.2 });
      p.dot(-5, -30, 2.6, "#ff6b6b");
      p.dot(2, -30, 2.6, "#69db7c");
      p.line([[-7, -25], [7, -25]], { w: 1.8 });
      break;
    case "tee":
      if (!furry(L)) p.curve([[-8, -54], [0, -49], [8, -54]], line);
      if (L.kind !== "human") p.ellipse(0, -21, 12, 14, { fill: PAPER, ink: false, alpha: 0.65 });
      break;
  }
  if (L.extra === "tie") p.poly([[-3.4, -48], [3.4, -48], [2.4, -43], [5, -22], [0, -15], [-5, -22], [-2.4, -43]], { fill: L.extraColor, w: 2.2 });
  if (L.extra === "bowtie") p.poly([[-10, -53], [0, -48], [10, -53], [10, -42], [0, -47], [-10, -42]], { fill: L.extraColor, w: 2.2 });
  if (L.extra === "badge") p.at(11, -36, () => star(p, 0, 0, 6.4, { fill: L.extraColor, w: 1.8 }));
  if (L.extra === "lanyard" || L.extra === "medal") {
    p.curve([[-9, -54], [0, -28], [9, -54]], { w: 2.6, ink: L.extra === "medal" ? C.redD : L.extraColor });
    if (L.extra === "medal") p.ellipse(0, -22, 7, 7, { fill: L.extraColor, w: 2.2 });
    else p.rect(-6, -28, 12, 14, 2, { fill: PAPER, w: 2 });
  }
  if (L.extra === "stethoscope") {
    p.curve([[-9, -54], [-8, -34], [2, -26], [9, -36], [9, -54]], { w: 3 });
    p.ellipse(1, -23, 4.6, 4.6, { fill: "#ced4da", w: 2.2 });
  }
}

/** 围在脖子上、要压住下巴的东西。 */
function neckwear(p: Pen, L: Look, chest: Pt, lean: number, t: number, still: boolean): void {
  if (L.extra !== "scarf") return;
  const sway = still ? 0 : Math.sin(t * 2.6) * 3;
  p.at(chest[0], chest[1], () => {
    p.blob([[-15, 1], [-20, 14 + sway * 0.3], [-24 - sway * 0.4, 27], [-14 - sway * 0.4, 30], [-10, 16], [-6, 3]], { fill: L.extraColor });
    p.line([[-22, 23], [-15, 25]], { w: 2 });
    p.blob([[-19, -5], [0, 0], [19, -5], [20, 4], [0, 10], [-20, 4]], { fill: L.extraColor });
    p.curve([[-6, 0], [-4, 4], [-6, 8]], { w: 2 });
  }, { rot: lean });
}

/** 身后的东西：披风、翅膀、书包、长头发、尾巴。 */
function behind(p: Pen, L: Look, chest: Pt, hip: Pt, headC: Pt, headRot: number, lean: number, t: number, still: boolean): void {
  const w = still ? 0 : Math.sin(t * 3);
  const w2 = still ? 0 : Math.sin(t * 3 + 1.2);
  if (L.extra === "cape") p.at(chest[0], chest[1], () => p.blob([[-14, 0], [14, 0], [21, 34], [18 + w * 3, 76], [2 + w2 * 3, 71], [-18 + w * 4, 79], [-34 + w2 * 5, 72], [-24, 34]], { fill: L.extraColor }), { rot: lean * 0.6 });
  if (L.extra === "wings")
    for (const s of [-1, 1]) p.at(chest[0] + s * 10, chest[1] + 12, () => (L.kind === "devil" ? p.poly([[0, 0], [12, -26], [40, -34], [36, -18], [42, -4], [28, -4], [24, 8], [12, 2]], { fill: L.extraColor }) : p.blob([[0, 6], [8, -18], [34, -34], [44, -20], [40, -4], [30, 8], [14, 14]], { fill: L.extraColor })), { sx: s, sy: 1, rot: s * w * 7 });
  if (L.extra === "backpack") p.at(chest[0] - 13, chest[1] + 26, () => p.rect(-14, -22, 24, 42, 9, { fill: L.extraColor }), { rot: lean });
  if (L.kind === "cat" || L.kind === "fox" || L.kind === "devil" || L.kind === "dog") {
    const fox = L.kind === "fox";
    const path: Pt[] = [[hip[0] - 14, hip[1] + 2], [hip[0] - 33, hip[1] + 6], [hip[0] - 44, hip[1] - 14 + w * 4], [hip[0] - 38 + w * 4, hip[1] - 32]];
    p.tube(path, fox ? 13 : 8, fox ? 17 : L.kind === "devil" ? 5 : 8, { fill: L.skin });
    if (L.kind === "devil") p.at(hip[0] - 38 + w * 4, hip[1] - 34, () => p.poly([[-7, 3], [0, -10], [7, 3]], { fill: L.skin }));
    if (fox) p.ellipse(path[3][0], path[3][1], 7.5, 7.5, { fill: PAPER, ink: false });
  }
  p.at(headC[0], headC[1], () => {
    const h = { fill: L.hairColor };
    if (L.hair === "long") p.blob([[-37, -14], [0, -42], [37, -14], [42, 22], [36 + w, 54], [16, 50], [-16, 50], [-38 + w, 56], [-43, 22]], h);
    if (L.hair === "bob") p.blob([[-39, -12], [0, -42], [39, -12], [43, 18], [34, 33], [-34, 33], [-43, 18]], h);
    if (L.hair === "tail") p.blob([[-28, -26], [-50, -28 + w], [-62, -2 + w * 3], [-54, 26 + w * 4], [-48, 6], [-38, -10]], h);
    if (L.hair === "twin") for (const s of [-1, 1]) p.blob([[s * 31, -20], [s * 52, -26], [s * 60, 0 + w * s * 2], [s * 50, 24 + w * 3], [s * 45, 4], [s * 34, -6]], h);
    if (L.hat === "hood") p.blob([[-41, -10], [-20, -44], [20, -44], [42, -10], [40, 26], [18, 42], [-18, 42], [-40, 26]], { fill: L.hatColor });
    if (L.kind === "rabbit") for (const s of [-1, 1]) p.at(s * 15, -30, () => {
      p.blob([[-9, 4], [-11, -24], [0, -46], [11, -24], [9, 4]], { fill: L.skin });
      p.blob([[-4, -2], [-5, -22], [0, -36], [5, -22], [4, -2]], { fill: "#ffc9de", ink: false });
    }, { rot: s * 9 + w * 2 * s });
    if (L.kind === "cat" || L.kind === "fox") for (const s of [-1, 1]) p.at(s * 22, -24, () => {
      p.poly([[-14, 5], [s * 5, -26], [14, 5]], { fill: L.skin });
      p.poly([[-7, 1], [s * 3.5, -15], [7, 1]], { fill: L.kind === "fox" ? "#fff" : "#ffa8a8", ink: false });
    }, { rot: s * 18 });
    if (L.kind === "bear" || L.kind === "panda") for (const s of [-1, 1]) {
      p.ellipse(s * 27, -27, 12, 12, { fill: L.kind === "panda" ? "#343a40" : L.skin });
      if (L.kind === "bear") p.ellipse(s * 27, -26, 6, 6, { fill: "#f3c7a1", ink: false });
    }
  }, { rot: headRot });
}

// ---- 头 ----

function head(p: Pen, L: Look, face: Face, gaze: Pt, talk: number, blink: number, t: number, turn: number, wink: boolean): void {
  const s = { fill: L.skin };
  const w = Math.sin(t * 3);
  if (L.kind === "robot") {
    p.line([[0, -34], [0, -48]], { w: 3 });
    p.ellipse(0, -52, 5.4, 5.4, { fill: Math.sin(t * 5) > 0 ? "#ff6b6b" : "#ffd43b" });
    for (const k of [-1, 1]) p.rect(k * 41 - 5, -9, 10, 20, 3, { fill: "#ced4da" });
    p.rect(-38, -34, 76, 68, 17, s);
    p.rect(-31, -25, 62, 50, 13, { fill: "#e7f5ff", w: 2.4 });
  } else if (L.kind === "alien") {
    for (const k of [-1, 1]) {
      p.curve([[k * 12, -32], [k * 20, -46], [k * 26 + w, -52]], { w: 3 });
      p.ellipse(k * 26 + w, -54, 5, 5, { fill: L.color2 });
    }
    p.blob([[0, -39], [31, -28], [40, -4], [26, 22], [0, 36], [-26, 22], [-40, -4], [-31, -28]], s);
  } else if (L.kind === "frog") {
    for (const k of [-1, 1]) p.ellipse(k * 19, -29, 13, 13, s);
    p.ellipse(0, 0, 41, 33, s);
  } else if (L.kind === "skeleton") {
    p.blob([[0, -37], [30, -26], [36, 0], [26, 20], [18, 34], [-18, 34], [-26, 20], [-36, 0], [-30, -26]], s);
  } else {
    if (L.kind === "human" || L.kind === "angel") for (const k of [-1, 1]) {
      const hide = Math.sign(turn) === k ? 1 - Math.abs(turn) * 0.9 : 1;
      if (hide > 0.3) p.ellipse(k * 36, 4, 6 * hide, 7.5, s);
    }
    p.blob([[0, -HEAD], [25, -28], [37, -4], [31, 20], [14, 33.5], [0, 35], [-14, 33.5], [-31, 20], [-37, -4], [-25, -28]], s);
  }
  const dx = turn * 11;
  if (L.kind === "fox") p.blob([[dx - 30, 9], [dx, 6], [dx + 28, 9], [dx + 17, 27], [0, 33], [dx - 20, 27]], { fill: PAPER, ink: false });
  if (L.kind === "bear" || L.kind === "dog") p.ellipse(dx, 15, 16, 12.5, { fill: "#fbe4cd", ink: false });
  if (L.kind === "panda") for (const k of [-1, 1]) p.ellipse(dx + k * 13, 2, 9.5, 12, { fill: "#495057", ink: false }, k * 24);
  if (L.kind === "dog") for (const k of [-1, 1]) p.blob([[k * 26, -29], [k * 41, -22], [k * 46, 6 + w], [k * 37, 18 + w], [k * 31, 0]], { fill: "#a8743f" });
  if (L.beard === "full" || L.beard === "long") {
    const long = L.beard === "long";
    const top: Pt[] = [[36, 0], [29, 9], [dx * 0.8 + 16, 11], [dx + 8, 8], [dx, 10], [dx - 8, 8], [dx * 0.8 - 16, 11], [-29, 9], [-36, 0]];
    const rim: Pt[] = long ? [[-36, 0], [-34, 30], [-15 + w, 64], [2 + w * 1.5, 78], [17 + w, 63], [34, 30], [36, 0]] : [[-36, 0], [-34, 22], [-17, 41], [0, 45], [17, 41], [34, 22], [36, 0]];
    p.blob([...rim, ...top.slice(1, -1)], { fill: L.hairColor, ink: false });
    p.curve(rim, {});
    p.curve([[-36, 0], [-29, 9], [dx * 0.8 - 18, 11]], { w: 1.8 });
    p.curve([[36, 0], [29, 9], [dx * 0.8 + 18, 11]], { w: 1.8 });
  }
  if (L.beard === "stubble") for (let i = 0; i < 9; i++) p.dot(-16 + i * 4 + dx * 0.5, 25 + (i % 2) * 3.4 + Math.abs(i - 4) * -0.6, 1);

  drawFace(p, L.kind === "panda" ? { ...face, brow: face.brow + 5 } : face, { look: gaze, talk, blink, t, wink }, turn);

  if (L.kind === "cat" || L.kind === "fox" || L.kind === "rabbit" || L.kind === "bear" || L.kind === "dog" || L.kind === "panda") p.blob([[dx - 4, 8], [dx + 4, 8], [dx, 12.5]], { fill: L.kind === "rabbit" || L.kind === "cat" ? "#ff8fab" : INK, w: 1.8 });
  if (L.kind === "cat") for (const k of [-1, 1]) for (const y of [9, 14]) p.line([[dx + k * 22, y], [k * 41 + dx * 0.4, y - 3 + (y - 9)]], { w: 1.8 });
  if (L.beard === "mustache") p.blob([[dx, 9], [dx + 12, 8], [dx + 19, 13], [dx + 9, 15], [dx, 12], [dx - 9, 15], [dx - 19, 13], [dx - 12, 8]], { fill: L.hairColor, w: 2.4 });
  if (L.kind === "devil") for (const k of [-1, 1]) p.poly([[k * 12, -31], [k * 24, -50], [k * 27, -25]], { fill: "#ffe3e3" });
  if (L.kind === "angel") p.ellipse(0, -56 + w * 1.5, 22, 6, { w: 4.4, ink: "#ffd43b" });

  hair(p, L, dx * 0.35, w);
  glasses(p, L, dx);
  hat(p, L, dx * 0.25, w);
}

function hair(p: Pen, L: Look, d: number, w: number): void {
  const s = { fill: L.hairColor };
  const cap = (fringe: Pt[]) => p.blob([[-38, 1], [-40, -16], [-27, -37], [0, -45], [27, -37], [40, -16], [38, 1], [33 + d * 0.3, -6], ...fringe, [-33 + d * 0.3, -6]], s);
  switch (L.hair) {
    case "short":
      cap([[27 + d, -19], [10 + d, -15], [-4 + d, -21], [-22 + d, -14]]);
      break;
    case "side":
      cap([[28 + d, -20], [6 + d, -17], [-12 + d, -25], [-25 + d, -14]]);
      p.curve([[-14 + d, -26], [-4 + d, -36], [10 + d, -40]], { w: 2, ink: "#ffffff", alpha: 0.35 });
      break;
    case "bob":
    case "long":
    case "tail":
    case "twin":
      cap([[28 + d, -14], [16 + d, -12], [2 + d, -23], [-12 + d, -14], [-26 + d, -10]]);
      break;
    case "bun":
      p.ellipse(d * 0.4, -49, 14, 12.5, s);
      p.curve([[-7, -50], [0, -46], [7, -51]], { w: 1.8, ink: "#ffffff", alpha: 0.4 });
      cap([[25 + d, -22], [4 + d, -28], [-22 + d, -20]]);
      break;
    case "spiky":
    case "messy": {
      const spikes: Pt[] = [[-38, 3], [-46, -9], [-37, -13], [-45, -27], [-31, -28], [-31, -46], [-15, -38], [-4, -54 + w * 0.8], [6, -41], [22, -50], [25, -35], [41, -33], [37, -17], [45, -8], [37, 3], [33 + d * 0.3, -7], [27 + d, -10], [22 + d, -21], [13 + d, -10], [3 + d, -23], [-7 + d, -11], [-16 + d, -23], [-24 + d, -9], [-32, -8]];
      p.poly(spikes, s);
      break;
    }
    case "curly":
      for (const [x, y, r] of [[-35, -8, 11], [-35, -24, 12], [-22, -37, 13], [-3, -43, 14], [17, -39, 13], [32, -26, 12], [36, -9, 11]] as const) p.ellipse(x, y, r, r, s);
      for (const [x, y, r] of [[-20, -24, 10], [-4, -28, 11], [13, -26, 10], [26, -18, 8]] as const) p.ellipse(x + d, y, r, r, { ...s, ink: false });
      break;
    case "tuft":
      p.blob([[-7 + d, -40], [-9 + d, -54 + w], [5 + d, -61 + w], [0 + d, -50 + w], [14 + d, -54 + w], [9 + d, -40]], s);
      cap([[29 + d, -20], [14 + d, -14], [6 + d, -24], [-8 + d, -13], [-14 + d, -23], [-26 + d, -12]]);
      break;
    case "grandpa":
      for (const k of [-1, 1]) for (const [x, y, r] of [[34, -8, 9], [38, 3, 8]] as const) p.ellipse(k * x, y, r, r, s);
      p.curve([[-16 + d, -25], [-10 + d, -29], [-3 + d, -30]], { w: 2, ink: PAPER });
      break;
    case "mohawk":
      p.poly([[-12, -32], [-20, -52], [-8, -47], [-5, -64], [4, -50], [14, -62], [14, -46], [24, -50], [15, -30], [2, -26]], s);
      break;
    case "bald":
    case "none":
      break;
  }
}

function glasses(p: Pen, L: Look, dx: number): void {
  const ex = (k: number) => dx + k * 12.8;
  switch (L.glasses) {
    case "round":
    case "square":
      for (const k of [-1, 1]) L.glasses === "round" ? p.ellipse(ex(k), 1.5, 11, 11, { w: 2.5, rough: 0.5 }) : p.rect(ex(k) - 11, -8.5, 22, 19, 5, { w: 2.7, rough: 0.5 });
      p.line([[dx - 2, 0], [dx + 2, 0]], { w: 2.4 });
      for (const k of [-1, 1]) p.line([[ex(k) + k * 11, -1], [k * 36, -3]], { w: 2.2 });
      break;
    case "shades":
      for (const k of [-1, 1]) p.blob([[ex(k) - 11, -7], [ex(k) + 11, -7], [ex(k) + 9, 7], [ex(k) - 8, 8]], { fill: "#343a40" });
      p.line([[dx - 36, -6], [dx + 34, -6]], { w: 3 });
      break;
    case "goggles":
      p.curve([[-36, -12], [dx, -19], [36, -12]], { w: 5, taper: 0 });
      for (const k of [-1, 1]) p.ellipse(ex(k), -18, 11.5, 10, { fill: "#a5d8ff" });
      break;
    case "mask":
      p.blob([[-36, -9], [dx, -7], [36, -9], [36, 8], [dx + 13, 11], [dx, 6], [dx - 13, 11], [-36, 8]], { fill: "#212529" });
      for (const k of [-1, 1]) {
        p.ellipse(ex(k), 1, 7.5, 6.5, { fill: PAPER, ink: false });
        p.dot(ex(k) + 1.5, 1, 2.9);
      }
      break;
    case "monocle":
      p.ellipse(ex(1), 1.5, 11, 11, { w: 2.6, ink: C.yellowD });
      break;
    case "eyepatch":
      p.line([[-34, -14], [34, 4]], { w: 3 });
      p.ellipse(ex(1), 1, 9.5, 9, { fill: "#212529" });
      break;
  }
}

function hat(p: Pen, L: Look, d: number, w: number): void {
  const s = { fill: L.hatColor };
  switch (L.hat) {
    case "cap":
      p.blob([[10, -28], [38, -26], [56, -18], [50, -13], [28, -19], [6, -21]], s);
      p.blob([[-38, -17], [-33, -39], [0, -50], [33, -39], [38, -19], [0, -23]], s);
      p.dot(0, -49, 3);
      break;
    case "hardhat":
      p.blob([[-35, -20], [-31, -42], [0, -53], [31, -42], [35, -20]], s);
      p.blob([[-44, -21], [0, -27], [46, -21], [44, -14], [0, -19], [-43, -14]], s);
      p.curve([[-10, -26], [-9, -44], [-5, -52]], { w: 2.4 });
      p.curve([[10, -26], [9, -44], [5, -52]], { w: 2.4 });
      break;
    case "chef":
      p.blob([[-29, -34], [-44, -50], [-31, -68], [-13, -68], [0, -78], [15, -68], [34, -67], [44, -49], [29, -34]], s);
      p.blob([[-31, -42], [0, -38], [31, -42], [32, -21], [0, -26], [-32, -21]], s);
      p.line([[-9, -48], [-8, -58]], { w: 1.8 });
      p.line([[10, -48], [11, -58]], { w: 1.8 });
      break;
    case "crown":
      p.poly([[-26, -30], [-31, -60], [-14, -46], [0, -66], [14, -46], [31, -60], [26, -30]], s);
      for (const x of [-15, 0, 15]) p.dot(x, -38, 2.8, x ? "#e03131" : "#1c7ed6");
      break;
    case "beret":
      p.blob([[-37, -21], [-44, -34], [-26, -50], [8, -52], [38, -40], [40, -26], [0, -27]], s);
      p.line([[-2, -51], [-1, -59]], { w: 4 });
      break;
    case "police":
      p.blob([[-41, -34], [-28, -53], [0, -59], [28, -53], [42, -34], [0, -30]], s);
      p.blob([[-33, -36], [0, -31], [33, -36], [34, -22], [0, -26], [-34, -22]], { fill: "#343a40" });
      p.blob([[-16, -24], [22, -25], [38, -17], [20, -12], [-6, -15]], { fill: "#212529" });
      p.at(d, -42, () => star(p, 0, 0, 7.5, { fill: "#ffd43b", w: 1.8 }));
      break;
    case "wizard":
      p.blob([[-26, -28], [-14, -66], [-6, -92], [14, -99 + w * 1.5], [6, -78], [17, -58], [28, -28]], s);
      p.blob([[-52, -23], [0, -33], [52, -23], [44, -15], [0, -21], [-44, -15]], s);
      p.at(-3, -52, () => star(p, 0, 0, 7, { fill: "#ffd43b", ink: false }));
      p.dot(9, -40, 2.4, "#ffd43b");
      p.dot(4, -74, 2.2, "#ffd43b");
      break;
    case "headphones":
      p.arc(0, -4, 42, -172, -8, { w: 6.4, taper: 0, ink: "#495057" }, 45);
      for (const k of [-1, 1]) p.rect(k * 41 - 7.5, -12, 15, 27, 7, s);
      break;
    case "headset":
      p.arc(0, -4, 41, -172, -8, { w: 4.6, taper: 0 }, 44);
      for (const k of [-1, 1]) p.rect(k * 40 - 6, -7, 12, 19, 5, s);
      p.curve([[-38, 10], [-31, 27], [-12, 29]], { w: 3 });
      p.ellipse(-9, 29, 5, 3.6, s);
      break;
    case "deerstalker":
      p.blob([[-37, -18], [-30, -42], [0, -52], [30, -42], [37, -18], [0, -25]], s);
      p.blob([[12, -24], [40, -26], [52, -15], [30, -14]], s);
      p.blob([[-12, -24], [-40, -26], [-50, -15], [-30, -14]], s);
      p.line([[-18, -30], [16, -46]], { w: 1.7 });
      p.line([[-8, -26], [27, -38]], { w: 1.7 });
      p.line([[-4, -50], [8, -26]], { w: 1.7 });
      p.blob([[0, -51], [-11, -60], [-13, -52]], s);
      p.blob([[0, -51], [11, -60], [13, -52]], s);
      break;
    case "grad":
      p.blob([[-28, -36], [28, -36], [31, -20], [0, -25], [-31, -20]], s);
      p.poly([[0, -58], [48, -42], [0, -27], [-48, -42]], s);
      p.curve([[0, -43], [30, -38], [35, -22 + w]], { w: 2.6, ink: "#ffd43b" });
      p.ellipse(35, -17 + w, 3.6, 6, { fill: "#ffd43b", w: 1.6 });
      break;
    case "santa":
      p.blob([[-33, -26], [-24, -52], [2, -66], [32, -56], [49, -36 + w * 2], [30, -40], [33, -24]], s);
      p.ellipse(50, -31 + w * 2, 8, 8, { fill: PAPER });
      p.blob([[-37, -31], [0, -37], [37, -31], [38, -18], [0, -23], [-38, -18]], { fill: PAPER });
      break;
    case "straw":
      p.blob([[-27, -28], [-22, -52], [0, -57], [22, -52], [27, -28]], s);
      p.blob([[-58, -23], [0, -34], [58, -23], [50, -14], [0, -21], [-50, -14]], s);
      p.curve([[-27, -33], [0, -37], [27, -33]], { w: 6, ink: "#e03131", taper: 0 });
      break;
    case "beanie":
      p.blob([[-37, -18], [-31, -42], [0, -51], [31, -42], [37, -18], [0, -23]], s);
      p.curve([[-36, -25], [0, -32], [36, -25]], { w: 2.4, ink: "#868e96" });
      break;
    case "party":
      p.poly([[-16, -34], [3, -76], [21, -33]], s);
      p.line([[-7, -52], [14, -45]], { w: 3, ink: "#ffd43b" });
      p.line([[-12, -42], [19, -38]], { w: 3, ink: "#ff8787" });
      p.at(3, -78, () => star(p, 0, 0, 8, { fill: "#ffd43b", w: 2 }));
      break;
    case "nurse":
      p.blob([[-24, -29], [-29, -49], [0, -55], [29, -49], [24, -29], [0, -33]], s);
      p.line([[0, -50], [0, -38]], { w: 4.4, ink: "#e03131", taper: 0 });
      p.line([[-6, -44], [6, -44]], { w: 4.4, ink: "#e03131", taper: 0 });
      break;
    case "pirate":
      p.blob([[-52, -25], [-31, -34], [-26, -56], [0, -63], [26, -56], [31, -34], [52, -25], [0, -21]], s);
      p.ellipse(0, -43, 7.5, 7, { fill: PAPER, ink: false });
      p.dot(-2.8, -43.5, 1.8);
      p.dot(2.8, -43.5, 1.8);
      p.line([[-9, -32], [9, -37]], { w: 2.6, ink: PAPER });
      p.line([[9, -32], [-9, -37]], { w: 2.6, ink: PAPER });
      break;
    case "astronaut":
      p.ellipse(0, -2, 48, 47, { w: 5 });
      p.ellipse(0, -2, 48, 47, { fill: "#d0ebff", ink: false, alpha: 0.28 });
      p.arc(0, -2, 39, -150, -110, { w: 4, ink: PAPER });
      for (const k of [-1, 1]) p.rect(k * 49 - 6, -10, 12, 20, 4, s);
      break;
    case "hood":
      p.raw(
        (() => {
          const o: Pt[] = [];
          for (let i = 0; i <= 26; i++) {
            const a = ((155 + (i / 26) * 230) * Math.PI) / 180;
            o.push([Math.cos(a) * 43, Math.sin(a) * 45 - 1]);
          }
          for (let i = 26; i >= 0; i--) {
            const a = ((155 + (i / 26) * 230) * Math.PI) / 180;
            o.push([Math.cos(a) * 33, Math.sin(a) * 28 - 1]);
          }
          return o;
        })(),
        true,
        s,
      );
      break;
  }
}

// ---- 头身一体的（幽灵、虫子、病毒、史莱姆） ----

interface Blob { hip: Pt; chest: Pt; headC: Pt; legA: { mid: Pt; end: Pt }; legB: { mid: Pt; end: Pt }; armA: { mid: Pt; end: Pt }; armB: { mid: Pt; end: Pt }; shA: Pt; shB: Pt; posed: Posed; face: Face; gaze: Pt; blink: number; t: number; headRot: number; input: ActorInput }

function blobBody(p: Pen, L: Look, b: Blob): void {
  const { t } = b;
  const w = (k: number) => (b.input.still ? 0 : Math.sin(t * 3 + k));
  const c: Pt = [(b.headC[0] + b.hip[0]) / 2, mix(b.headC[1], b.hip[1], 0.42)];
  const thin = (a: Pt, m: Pt, e: Pt) => {
    p.tube([a, m, e], 9, 8, { fill: L.kind === "bug" ? L.color2 : L.skin });
    p.ellipse(e[0], e[1], 7, 7, { fill: L.kind === "bug" ? L.color2 : L.skin });
  };
  const hold = () => {
    if (!b.input.hold) return;
    const at: Pt = b.input.holdBoth ? [(b.armA.end[0] + b.armB.end[0]) / 2, (b.armA.end[1] + b.armB.end[1]) / 2] : b.armA.end;
    p.at(at[0], at[1], () => b.input.hold!(p, b.input.holdBoth ? "both" : "a"));
  };
  const look = { look: b.gaze, talk: b.input.talk ?? 0, blink: b.blink, t, wink: b.input.wink };
  if (L.kind === "ghost") {
    if (!b.posed.front) thin(add(b.shB, [12, 4]), b.armB.mid, b.armB.end);
    p.at(c[0], c[1], () => {
      const hem: Pt[] = [[42, 66], [28, 56 + w(0) * 3], [14, 68 + w(1) * 3], [0, 57 + w(2) * 3], [-14, 68 + w(3) * 3], [-28, 56 + w(4) * 3], [-42, 66]];
      p.blob([[-40, 20], [-39, -24], [-24, -52], [0, -60], [24, -52], [39, -24], [40, 20], ...hem], { fill: L.skin });
      p.at(0, -20, () => drawFace(p, b.face, look, b.posed.rig.turn), { sx: 1.05 });
    }, { rot: b.headRot * 0.5 });
    if (b.posed.front) thin(add(b.shB, [12, 4]), b.armB.mid, b.armB.end);
    hold();
    thin(add(b.shA, [-10, 4]), b.armA.mid, b.armA.end);
    return;
  }
  const legs = () => {
    for (const [x, l] of [[8, b.legB], [-8, b.legA]] as const) {
      p.tube([add(b.hip, [x * 1.4, -4]), l.mid, l.end], 9, 8, { fill: L.legs });
      p.blob([[l.end[0] - 7, l.end[1] - 2], [l.end[0] + 5, l.end[1] - 4], [l.end[0] + 13, l.end[1] + 5], [l.end[0] - 7, l.end[1] + 7]], { fill: L.legs });
    }
  };
  if (L.kind === "slime") {
    const g = w(0) * 0.04;
    p.at(b.hip[0], 0, () => {
      p.blob([[-58, 0], [-60, -30], [-44, -76], [0, -104], [44, -76], [60, -30], [58, 0], [0, 4]], { fill: L.skin });
      p.blob([[-40, -62], [-30, -78], [-14, -88], [-20, -76], [-32, -58]], { fill: PAPER, ink: false, alpha: 0.7 });
      p.at(4, -46, () => drawFace(p, b.face, look, b.posed.rig.turn), { sx: 1.15 });
    }, { sx: 1 + g, sy: 1 - g });
    hold();
    return;
  }
  legs();
  if (!b.posed.front) thin(add(b.shB, [18, 14]), b.armB.mid, b.armB.end);
  p.at(c[0], c[1], () => {
    if (L.kind === "bug") {
      for (const k of [-1, 1]) {
        p.curve([[k * 14, -46], [k * 22, -66], [k * 36 + w(k) * 3, -72]], { w: 3.4 });
        p.dot(k * 36 + w(k) * 3, -72, 5.4);
        for (const y of [12, 30]) p.line([[k * 40, y], [k * 58, y - 6 + w(y) * 2], [k * 64, y + 8 + w(y) * 2]], { w: 4.4, ink: L.color2 });
      }
      p.blob([[0, -54], [38, -34], [49, 8], [32, 42], [0, 50], [-32, 42], [-49, 8], [-38, -34]], { fill: L.color });
      p.blob([[-41, -26], [0, -56], [41, -26], [38, -4], [0, 6], [-38, -4]], { fill: L.color2 });
      p.line([[0, 6], [0, 49]], { w: 3 });
      for (const [x, y, r] of [[-25, 20, 7], [25, 20, 7], [-15, 38, 4.5], [15, 38, 4.5]] as const) p.dot(x, y, r, L.color2);
      p.ellipse(0, -14, 33, 25, { fill: "#ffc9c9", w: 2.4 });
      p.at(0, -18, () => drawFace(p, b.face, look, b.posed.rig.turn * 0.6), { sx: 0.9 });
      for (const k of [-1, 1]) p.poly([[k * 5, 3], [k * 9, 3], [k * 7, 9]], { fill: PAPER, w: 1.6 });
    } else {
      for (let i = 0; i < 11; i++) {
        const a = (i / 11) * Math.PI * 2 + 0.2;
        const k = 56 + w(i) * 3;
        p.line([[Math.cos(a) * 40, Math.sin(a) * 40], [Math.cos(a) * k, Math.sin(a) * k]], { w: 5, ink: INK });
        p.ellipse(Math.cos(a) * (k + 3), Math.sin(a) * (k + 3), 6.5, 6.5, { fill: L.color });
      }
      p.ellipse(0, 0, 45, 45, { fill: L.skin });
      for (const [x, y, r] of [[-25, -25, 6], [28, 24, 7], [-28, 24, 5]] as const) p.ellipse(x, y, r, r, { fill: L.color, ink: false, alpha: 0.5 });
      p.at(0, -4, () => drawFace(p, b.face, look, b.posed.rig.turn), { sx: 1.05 });
    }
  }, { rot: b.headRot * 0.7 });
  if (b.posed.front) thin(add(b.shB, [18, 14]), b.armB.mid, b.armB.end);
  hold();
  thin(add(b.shA, [-18, 14]), b.armA.mid, b.armA.end);
}

export { heart, star };
/** 说话的嘴（没有录音时）：音节的节奏，不是正弦。 */
export const chatter = (t: number) => clamp(0.45 + noise(t * 9, 3) * 0.75) * (noise(t * 1.6, 8) > -0.72 ? 1 : 0);
