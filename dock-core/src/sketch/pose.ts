// 人物的骨架和姿势。坐标：脚底中点是原点，朝上是负的 y，身高约 200，默认朝右。
// 姿势是「时间 → 骨架」的函数：会挥手、会打字、会跑；两个姿势之间按数值过渡，任何时刻都能算（拖进度、导出都一样）。

import { mix, noise } from "./ink.ts";

export type HandShape = "mitt" | "open" | "point" | "fist" | "thumb";

export interface Rig {
  /** 整个人的位移（跳起来）、旋转、压扁（1 = 不变，小于 1 = 蹲缩）。 */
  x: number; y: number; rot: number; sq: number;
  /** 胯多高、往前送多少。 */
  hip: number; hipX: number;
  /** 上身前倾（度）、弓背。 */
  lean: number; bend: number;
  /** 头：歪（度）、低头（像素）、往哪边转（−1–1）。 */
  tilt: number; nod: number; turn: number;
  /** 近侧手 A、远侧手 B：相对胸口。弯肘：胳膊朝右伸时正 = 肘往下，垂着时正 = 肘往左。 */
  ax: number; ay: number; ae: number;
  bx: number; by: number; be: number;
  /** 两只脚：相对地面原点（y 是抬多高）；膝盖往哪边弯。 */
  fax: number; fay: number; ka: number;
  fbx: number; fby: number; kb: number;
  shrug: number;
}
export interface Posed {
  rig: Rig;
  handA: HandShape;
  handB: HandShape;
  /** 远侧的胳膊也画在身前（抱臂、双手捧东西）。 */
  front: boolean;
  /** 走路时手跟着摆。 */
  free: boolean;
  /** 要配的家具：坐着的凳子、打字的桌子。 */
  seat: "" | "stool" | "desk";
}

const STAND: Rig = {
  x: 0, y: 0, rot: 0, sq: 1, hip: 58, hipX: 0, lean: 0, bend: 0, tilt: 0, nod: 0, turn: 0.35,
  ax: -25, ay: 46, ae: 0.5, bx: 26, by: 46, be: -0.5,
  fax: -12, fay: 0, ka: 0.2, fbx: 13, fby: 0, kb: 0.2, shrug: 0,
};

type Def = { rig: (t: number, since: number, aim: number) => Partial<Rig>; a?: HandShape; b?: HandShape; front?: boolean; free?: boolean; seat?: Posed["seat"]; note: string };

const S = Math.sin;
const TAU = Math.PI * 2;
/** 0→1→0 的小跳。 */
const hop = (t: number, hz: number) => Math.abs(S(t * Math.PI * hz));

const DEFS = {
  // —— 站着 ——
  stand: { rig: () => ({}), free: true, note: "relaxed" },
  hips: { rig: () => ({ ax: -20, ay: 34, ae: 1, bx: 21, by: 34, be: -1, fax: -17, fbx: 18 }), a: "fist", b: "fist", note: "hands on hips, confident" },
  cross: { rig: () => ({ ax: 15, ay: 20, ae: 1, bx: -13, by: 24, be: -1, lean: -3 }), front: true, note: "arms crossed" },
  think: { rig: (t) => ({ ax: 15, ay: -7, ae: 1, bx: -6, by: 27, be: -1, tilt: 7 + S(t * 1.3) * 2, lean: 2, hipX: -2 }), a: "fist", front: true, note: "hand on chin" },
  scratch: { rig: (t) => ({ ax: -21 + S(t * 13) * 3, ay: -73, ae: -1, bx: 22, by: 34, be: -1, tilt: -9 }), a: "open", note: "scratching the head, puzzled" },
  shrug: { rig: (t) => ({ ax: -46, ay: 16 + S(t * 2) * 2, ae: -0.9, bx: 47, by: 16 + S(t * 2) * 2, be: 0.9, shrug: 9, tilt: -8 }), a: "open", b: "open", note: "no idea" },
  facepalm: { rig: () => ({ ax: 14, ay: -38, ae: 1, bx: 20, by: 38, be: -1, nod: 5, tilt: 8, lean: 5, bend: 4 }), a: "open", note: "hand over the face" },
  panic: { rig: (t) => ({ x: S(t * 27) * 1.6, ax: -33, ay: -45, ae: -1, bx: 35, by: -45, be: 1, tilt: S(t * 9) * 5, sq: 0.97, fax: -16, fbx: 17 }), a: "open", b: "open", note: "hands on the head" },
  startle: { rig: (_t, s) => ({ y: -16 * Math.max(0, 1 - s * 3) * hop(s, 3), ax: -50, ay: -16, ae: -0.6, bx: 48, by: -20, be: 0.6, lean: -9, fax: -20, fbx: 20, tilt: -5 }), a: "open", b: "open", note: "jumps back in surprise" },
  tired: { rig: (t) => ({ ax: 4 + S(t * 1.6) * 3, ay: 54, ae: 0.2, bx: 28 + S(t * 1.6) * 3, by: 53, be: -0.2, lean: 17, bend: 8, nod: 8, tilt: 10, hip: 55 }), note: "slumped" },
  stomp: { rig: (t) => ({ ax: -27, ay: 42, ae: 0.9, bx: 29, by: 42, be: -0.9, fbx: 16, fby: hop(t, 2.2) * 14, kb: 1, lean: 5, tilt: S(t * 14) * 2 }), a: "fist", b: "fist", note: "angry, stamping a foot" },
  salute: { rig: () => ({ ax: -17, ay: -52, ae: -1, bx: 24, by: 48, be: -0.3, lean: -2 }), a: "open", note: "salutes" },
  bow: { rig: (_t, s) => ({ lean: 46 * (0.5 - 0.5 * Math.cos(Math.min(1, s / 1.1) * Math.PI)), nod: 6, ax: 8, ay: 48, ae: 0.2, bx: 14, by: 48, be: 0.2 }), note: "bows" },
  // —— 说话、指点 ——
  talk: {
    rig: (t) => {
      // 三个手势慢慢换：摊一只手、两手比划、收一收。
      const k = noise(t * 0.55, 4);
      const b = S(t * 5.2) * 3;
      return { ax: mix(18, 42, 0.5 + k * 0.5), ay: mix(20, -6, 0.5 + k * 0.5) + b, ae: 0.9, bx: mix(44, 24, 0.5 + noise(t * 0.5, 9) * 0.5), by: mix(8, 36, 0.5 + noise(t * 0.5, 9) * 0.5) - b, be: 0.7, tilt: noise(t * 0.8, 2) * 5, lean: 2 + noise(t * 0.6, 7) * 3 };
    },
    a: "open", b: "open", note: "talking with the hands",
  },
  explain: { rig: (t) => ({ ax: -43, ay: 8 + S(t * 2.4) * 4, ae: -0.8, bx: 46, by: 6 - S(t * 2.4) * 4, be: 0.8, tilt: S(t * 1.2) * 3 }), a: "open", b: "open", note: "both palms open" },
  present: { rig: (t) => ({ ax: 53, ay: -8 + S(t * 2) * 2, ae: 0.5, bx: 19, by: 36, be: -1, lean: -3 }), a: "open", note: "shows something beside them" },
  point: { rig: (_t, _s, aim) => ({ ax: Math.cos((aim * Math.PI) / 180) * 57, ay: -4 + Math.sin((aim * Math.PI) / 180) * 57, ae: Math.cos((aim * Math.PI) / 180) * 0.25, bx: 20, by: 35, be: -1, lean: Math.cos((aim * Math.PI) / 180) * 5, tilt: 2 }), a: "point", note: "points ahead, at whatever is in front of them" },
  idea: { rig: (t, s) => ({ y: -8 * Math.max(0, 1 - s * 2.5) * hop(s, 2.5), ax: -20, ay: 34, ae: 1, bx: 45, by: -46 + S(t * 3) * 1.5, be: 0.9, tilt: -5 }), a: "fist", b: "point", note: "a finger up: got it!" },
  wave: { rig: (t) => ({ ax: -36 + S(t * 11) * 9, ay: -52, ae: -0.8, bx: 24, by: 45, be: -0.5, tilt: -5 }), a: "open", note: "waves hello" },
  stop: { rig: () => ({ ax: 53, ay: -14, ae: 0.3, bx: 22, by: 38, be: -1, lean: -6, fax: -18, fbx: 15 }), a: "open", note: "palm out: stop" },
  thumbs: { rig: (t) => ({ ax: 41, ay: -8 + S(t * 4) * 2, ae: 0.9, bx: 21, by: 34, be: -1, tilt: 4 }), a: "thumb", note: "thumbs up" },
  beg: { rig: (t) => ({ ax: 23, ay: 2 + S(t * 9) * 1.5, ae: 1, bx: 29, by: 2 + S(t * 9) * 1.5, be: 1, lean: 9, hip: 52, bend: 3 }), a: "fist", b: "fist", front: true, note: "hands together: please" },
  whisper: { rig: () => ({ ax: -18, ay: 36, ae: 1, bx: 38, by: -24, be: 1, lean: 14, tilt: 8 }), b: "open", front: true, note: "a hand beside the mouth" },
  // —— 高兴 ——
  cheer: { rig: (t) => ({ y: -hop(t, 1.9) * 17, ax: -35 + S(t * 12) * 3, ay: -51, ae: -0.5, bx: 37 + S(t * 12) * 3, by: -51, be: 0.5, fax: -17, fbx: 18, ka: 0.8, kb: 0.8, sq: 0.97 + hop(t, 1.9) * 0.05 }), a: "fist", b: "fist", note: "jumps with both arms up" },
  clap: { rig: (t) => { const g = hop(t, 4.4) * 13; return { ax: 24 - g, ay: 2, ae: 1, bx: 28 + g, by: 2, be: 1, tilt: S(t * 3) * 3 }; }, a: "open", b: "open", front: true, note: "claps" },
  dance: { rig: (t) => { const s = S(t * TAU * 0.95); return { x: s * 5, hipX: s * 8, hip: 55 + hop(t, 1.9) * 3, lean: -s * 9, tilt: s * 10, ax: -40, ay: s > 0 ? -42 : 12, ae: -0.7, bx: 42, by: s > 0 ? 12 : -42, be: 0.7, fax: -16, fbx: 17, fay: Math.max(0, s) * 8, fby: Math.max(0, -s) * 8 }; }, a: "fist", b: "fist", note: "dances" },
  flex: { rig: (t) => ({ ax: -41, ay: -24 + S(t * 5) * 2, ae: -1, bx: 43, by: -24 + S(t * 5) * 2, be: 1, fax: -18, fbx: 19 }), a: "fist", b: "fist", note: "shows off the muscles" },
  hug: { rig: () => ({ ax: 47, ay: 4, ae: 0.8, bx: 51, by: -2, be: 0.7, lean: 7 }), a: "open", b: "open", front: true, note: "arms out for a hug" },
  // —— 难过 ——
  cry: { rig: (t) => ({ x: S(t * 19) * 0.9, ax: -17, ay: -24, ae: -0.9, bx: 31, by: -24, be: 0.9, nod: 4, bend: 5, lean: 5, hip: 54, tilt: S(t * 2.2) * 5 }), a: "fist", b: "fist", front: true, note: "sobs, fists by the cheeks" },
  kneel: { rig: () => ({ hip: 31, hipX: -4, fax: -36, fay: 0, ka: 1, fbx: 14, fby: 0, kb: 1, ax: 8, ay: 46, ae: 0.3, bx: 22, by: 46, be: 0.2, lean: 13, nod: 8, bend: 6 }), note: "on one knee" },
  faint: { rig: (_t, s) => ({ rot: -88 * Math.min(1, s * 2.4) ** 2, x: 40 * Math.min(1, s * 2.4), y: -14 * Math.min(1, s * 2.4), ax: -34, ay: 10, ae: -0.5, bx: 46, by: -8, be: 0.5, fax: -14, fbx: 20 }), a: "open", b: "open", note: "falls over" },
  // —— 干活 ——
  type: { rig: (t) => ({ hip: 34, hipX: -12, fax: 10, fbx: 24, ka: 1, kb: 1, ax: 35 + S(t * 21) * 3, ay: 28 + Math.max(0, S(t * 17)) * 4, ae: 1, bx: 45 + S(t * 19 + 2) * 3, by: 27 + Math.max(0, S(t * 23 + 1)) * 4, be: 1, lean: 8, nod: 3, turn: 0.7, tilt: noise(t, 3) * 3 }), a: "mitt", b: "mitt", front: true, seat: "desk", note: "types at a laptop on a desk" },
  sit: { rig: () => ({ hip: 34, hipX: -10, fax: 18, fbx: 30, ka: 1, kb: 1, ax: 12, ay: 45, ae: 0.7, bx: 24, by: 43, be: -0.3 }), seat: "stool", note: "sits on a stool" },
  sip: {
    rig: (t) => {
      // 捧着杯子，隔几秒端起来抿一口。
      const u = (t / 5.2) % 1;
      const k = u < 0.62 ? 0 : S(((u - 0.62) / 0.38) * Math.PI) ** 0.7;
      return { hip: 34, hipX: -10, fax: 18, fbx: 30, ka: 1, kb: 1, ax: mix(33, 24, k), ay: mix(14, -17, k), ae: 1, bx: 26, by: 43, be: -0.3, tilt: mix(2, -5, k), nod: mix(1, -1, k), turn: 0.5 };
    },
    a: "fist", seat: "stool", note: "sits with a hot drink, sips now and then",
  },
  read: { rig: (t) => ({ ax: 13, ay: 20, ae: 1, bx: 45, by: 18, be: 1, nod: 5, tilt: 7 + S(t * 0.9) * 2, turn: 0.45 }), front: true, note: "reads what they hold (a book by default)" },
  write: { rig: (t) => ({ ax: 44 + S(t * 9) * 7, ay: -6 + S(t * 5.3) * 6, ae: 0.8, bx: 21, by: 36, be: -1, lean: 5, turn: 0.75 }), a: "fist", note: "writes in the air / on a board" },
  search: { rig: (t) => ({ ax: 48 + S(t * 1.7) * 6, ay: -12 + S(t * 2.3) * 9, ae: 0.6, bx: 17, by: 36, be: -1, lean: 12 + S(t * 1.7) * 3, turn: 0.75, nod: 2, hip: 54 }), a: "fist", note: "looks around with a magnifier" },
  look: { rig: (t) => ({ ax: -9, ay: -56, ae: -1, bx: 21, by: 35, be: -1, lean: 9, tilt: 3, turn: 0.5 + S(t * 1.1) * 0.35 }), a: "open", note: "shades the eyes, looking far" },
  phone: { rig: (t) => ({ ax: 27, ay: -2, ae: 1, bx: 21, by: 37, be: -1, nod: 5, tilt: 6 + S(t) * 2 }), a: "fist", note: "looks at a phone" },
  hold: { rig: () => ({ ax: 37, ay: 9, ae: 0.9, bx: 24, by: 45, be: -0.5 }), a: "fist", note: "holds something in one hand" },
  offer: { rig: () => ({ ax: 55, ay: -3, ae: 0.4, bx: 21, by: 38, be: -0.9, lean: 5 }), a: "open", note: "hands something over" },
  lift: { rig: (t) => ({ ax: -20, ay: -54, ae: -0.8, bx: 22, by: -54, be: 0.8, y: S(t * 6) * 0.8, fax: -15, fbx: 16 }), a: "open", b: "open", note: "holds something above the head" },
  carry: { rig: (t) => ({ ax: 26, ay: 28, ae: 0.9, bx: 42, by: 28, be: 0.6, lean: -7, hip: 55, y: S(t * 7) * 0.6 }), front: true, note: "carries a box in both arms" },
  push: { rig: (t) => ({ ax: 51, ay: 0, ae: 0.7, bx: 55, by: -8, be: 0.7, lean: 22, hip: 50, fax: -44 + S(t * 6) * 4, fbx: -12 + S(t * 6 + 1) * 4, ka: 0.6, kb: 1 }), a: "open", b: "open", front: true, note: "pushes hard" },
  pull: { rig: (t) => ({ ax: 50, ay: 12 + S(t * 6), ae: 0.3, bx: 54, by: 10 + S(t * 6), be: 0.3, lean: -22, hip: 50, fax: 6, fbx: 34, ka: 0.8, kb: 0.4 }), a: "fist", b: "fist", front: true, note: "pulls a rope" },
  hammer: { rig: (t) => { const k = Math.max(0, S(t * 8)); return { ax: mix(47, 26, k), ay: mix(16, -52, k), ae: 0.9, bx: 40, by: 30, be: 0.6, lean: mix(12, -4, k) }; }, a: "fist", front: true, note: "hammers away" },
  throw: { rig: (_t, s) => { const k = s < 0.28 ? s / 0.28 : Math.max(0, 1 - (s - 0.28) / 0.14); return { ax: mix(53, -40, k), ay: mix(-14, -40, k), ae: mix(0.4, -0.8, k), bx: mix(16, 44, k), by: mix(38, -4, k), be: mix(-0.5, 0.6, k), lean: mix(12, -14, k), fbx: mix(22, 14, k), fax: -18 }; }, a: "open", note: "winds up and throws" },
  // —— 动 ——
  run: { rig: (t) => ({ ...step(t * TAU * 1.75, 1.5), lean: 14, ax: S(t * TAU * 1.75) * -32 + 6, ay: 18, ae: 1, bx: S(t * TAU * 1.75) * 32 + 6, by: 18, be: 1, y: -Math.abs(Math.cos(t * TAU * 1.75)) * 6 }), a: "fist", b: "fist", note: "runs on the spot / while moving" },
  sneak: { rig: (t) => ({ ...step(t * TAU * 0.8, 0.8), hip: 47, lean: 22, ax: 34, ay: 6 + S(t * 5) * 4, ae: 1, bx: 48, by: 0 - S(t * 5) * 4, be: 1, ka: 1, kb: 1, bend: 6 }), a: "open", b: "open", front: true, note: "tiptoes" },
  jump: { rig: (t) => { const k = hop(t, 1.3); return { y: -k * 46, ax: mix(-34, -40, k), ay: mix(30, -40, k), ae: -0.4, bx: mix(36, 42, k), by: mix(30, -40, k), be: 0.4, ka: 1, kb: 1, hip: mix(48, 60, k), sq: mix(0.93, 1.03, k), fax: -15, fbx: 16 }; }, a: "open", b: "open", note: "jumps up and down" },
  fly: { rig: (t) => ({ y: -34 + S(t * 3) * 6, rot: 62, ax: 14, ay: -62, ae: 0.2, bx: 20, by: 42, be: -0.3, fax: -8, fay: -4, fbx: 8, fby: 4, tilt: -34, nod: -4 }), a: "fist", note: "flies like a superhero" },
  float: { rig: (t) => ({ y: -30 + S(t * 1.7) * 8, rot: S(t * 0.9) * 6, ax: -42, ay: 4 + S(t * 1.7 + 1) * 6, ae: -0.4, bx: 44, by: 2 + S(t * 1.7) * 6, be: 0.4, ka: 1, kb: 1, fax: -14, fay: 10, fbx: 12, fby: 3 }), a: "open", b: "open", note: "drifts, weightless" },
  climb: { rig: (t) => { const s = S(t * 6); return { ax: 20, ay: -44 + s * 12, ae: 0.8, bx: 30, by: -44 - s * 12, be: 0.8, fax: 8, fay: 14 + s * 10, fbx: 14, fby: 14 - s * 10, ka: 1, kb: 1, lean: 6, turn: 0.8 }; }, a: "fist", b: "fist", front: true, note: "climbs" },
  sleep: { rig: (t) => ({ hip: 34, hipX: -10, fax: 18, fbx: 30, ka: 1, kb: 1, ax: 14, ay: 44, ae: 0.7, bx: 26, by: 43, be: -0.3, lean: 14 + S(t * 1.4) * 2, nod: 9 + S(t * 1.4) * 2, tilt: 14, bend: 6 }), seat: "stool", note: "nods off on a stool" },
} as const satisfies Record<string, Def>;

export type PoseName = keyof typeof DEFS;
export const POSES = Object.keys(DEFS) as PoseName[];
export const poseNote = (p: PoseName): string => DEFS[p].note;
export const isPose = (p: string): p is PoseName => p in DEFS;

/** 迈步：两只脚前后换。 */
function step(phase: number, size: number): Partial<Rig> {
  const s = S(phase);
  const c = Math.cos(phase);
  return { fax: s * 24 * size, fay: Math.max(0, c) * 13 * size, fbx: -s * 24 * size, fby: Math.max(0, -c) * 13 * size, ka: 1, kb: 1 };
}

/** 某个姿势在 `t` 秒的样子；`since` = 摆出这个姿势多久了；`aim` = 指向的角度（度，0 = 正前方，负的朝上）。 */
export function posed(name: PoseName, t: number, since = 9, aim = -8): Posed {
  const d: Def = DEFS[name];
  return { rig: { ...STAND, ...d.rig(t, since, aim) }, handA: d.a ?? "mitt", handB: d.b ?? "mitt", front: !!d.front, free: !!d.free, seat: d.seat ?? "" };
}

export function mixPosed(a: Posed, b: Posed, k: number): Posed {
  if (k <= 0) return a;
  if (k >= 1) return b;
  const rig = {} as Rig;
  for (const key of Object.keys(a.rig) as (keyof Rig)[]) rig[key] = mix(a.rig[key], b.rig[key], k);
  const late = k < 0.5 ? a : b;
  return { rig, handA: late.handA, handB: late.handB, front: late.front, free: late.free, seat: late.seat };
}

/** 走起来：脚换成迈步，手空着就跟着摆。`amount` 0–1，`phase` 是弧度。 */
export function walking(p: Posed, phase: number, amount: number): Posed {
  if (amount <= 0) return p;
  const w = step(phase, 0.95 + amount * 0.25);
  const rig = { ...p.rig };
  for (const [k, v] of Object.entries(w) as [keyof Rig, number][]) rig[k] = mix(rig[k], v, amount);
  rig.y -= Math.abs(Math.cos(phase)) * 4 * amount;
  rig.lean += 6 * amount;
  rig.hip = mix(rig.hip, 56, amount);
  rig.hipX = mix(rig.hipX, 0, amount);
  if (p.free) {
    rig.ax = mix(rig.ax, -S(phase) * 25 - 2, amount);
    rig.bx = mix(rig.bx, S(phase) * 25 + 4, amount);
    rig.ay = mix(rig.ay, 40, amount);
    rig.by = mix(rig.by, 40, amount);
    rig.ae = mix(rig.ae, 0.6, amount);
    rig.be = mix(rig.be, 0.6, amount);
  }
  return { ...p, rig, seat: amount > 0.5 ? "" : p.seat };
}
