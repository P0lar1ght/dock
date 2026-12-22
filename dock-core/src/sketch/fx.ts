// 特效、头顶的记号、气泡。都是时间的函数：给「发生了多久」就能画，随便拖进度。

import { C, INK, PAPER, Pen, clamp, mix, noise, rnd, smooth, spring, type Pt } from "./ink.ts";
import { drop, heart, star } from "./face.ts";

const S = Math.sin;
const Cs = Math.cos;
/** 均匀撒开的 0–1（黄金分割），不扎堆。 */
const spread = (i: number) => (i * 0.61803 + 0.21) % 1;
const TAU = Math.PI * 2;
const BRIGHT = ["#ff6b6b", "#ffa94d", "#ffd43b", "#69db7c", "#4dabf7", "#9775fa", "#f783ac"];

// ---- 头顶的记号（跟着情绪走；原点在头顶上方，越大越上） ----

const EMOTES = {
  "?": (p: Pen, t: number) => p.at(0, -24, () => { p.curve([[-11, -12], [-6, -25], [8, -25], [12, -12], [1, -2], [0, 7]], { w: 6.4, ink: C.violetD }); p.dot(0, 18, 4.2, C.violetD); }, { rot: S(t * 3) * 10 }),
  "!": (p: Pen, t: number) => p.at(0, -24, () => { p.poly([[-5, -28], [5, -28], [2.6, 4], [-2.6, 4]], { fill: C.redD, ink: C.redD, w: 2.4 }); p.dot(0, 14, 4.6, C.redD); }, { rot: S(t * 16) * 5, sx: 1 + S(t * 16) * 0.05 }),
  dots: (p: Pen, t: number) => { for (let i = 0; i < 3; i++) p.dot(-16 + i * 16, -14 - Math.max(0, S(t * 5 - i * 0.9)) * 8, 4.6, "#868e96"); },
  bulb: (p: Pen, t: number) => { for (let i = 0; i < 7; i++) p.at(0, -34, () => p.line([[0, -26 - S(t * 7 + i) * 2], [0, -36]], { w: 4, ink: "#fcc419" }), { rot: -105 + i * 35 }); p.raw([[-8, -14], [-18, -28], [-17, -44], [0, -54], [17, -44], [18, -28], [8, -14]], true, { fill: "#ffe066" }); p.rect(-8, -14, 16, 11, 3, { fill: "#adb5bd", w: 2.4 }); p.line([[-4, -16], [-5, -30], [0, -27], [5, -30], [4, -16]], { w: 1.8, ink: C.orangeD }); },
  sweat: (p: Pen, t: number) => { for (const [x, d] of [[26, 0], [38, 0.45]] as const) { const u = (t * 1.1 + d) % 1; drop(p, x + u * 8, 4 + u * 22 - S(u * 3.1) * 8, 5.4, { alpha: 1 - u * u }); } },
  anger: (p: Pen, t: number) => p.at(28, -6, () => { for (const a of [0, 90, 180, 270]) p.at(0, 0, () => p.curve([[4, 14], [6, 6], [14, 4]], { w: 4.6, ink: C.redD }), { rot: a }); }, { sx: 1 + S(t * 10) * 0.12 }),
  steam: (p: Pen, t: number) => { for (const k of [-1, 1]) for (let i = 0; i < 2; i++) { const u = (t * 1.5 + i * 0.5) % 1; p.at(k * (34 + u * 22), 14 - u * 16, () => puff(p, 7 + u * 8, { fill: "#f1f3f5", w: 2.2 }), { alpha: 1 - u }); } },
  hearts: (p: Pen, t: number) => { for (let i = 0; i < 3; i++) { const u = (t * 0.6 + i / 3) % 1; heart(p, -18 + i * 18 + S(u * 6 + i) * 5, 4 - u * 48, 6 + S(u * 3.1) * 4, { fill: "#ff6b6b", w: 2, alpha: Math.min(1, 2.4 * (1 - u)) }); } },
  sparkle: (p: Pen, t: number) => { for (let i = 0; i < 4; i++) { const u = (t * 0.9 + i * 0.27) % 1; twinkle(p, [-44, -22, 26, 46][i], [4, -20, -24, 2][i], 9 * S(u * Math.PI), "#fcc419"); } },
  zzz: (p: Pen, t: number) => { for (let i = 0; i < 3; i++) { const u = (t * 0.42 + i / 3) % 1; const k = 5 + u * 9; p.at(16 + u * 34 + S(u * 5) * 4, 4 - u * 52, () => p.line([[-k, -k], [k, -k], [-k, k], [k, k]], { w: 3.6, ink: C.blueD, taper: 0.2 }), { alpha: Math.min(1, 3 * (1 - u), u * 6), rot: S(t * 2 + i) * 8 }); } },
  stars: (p: Pen, t: number) => { for (let i = 0; i < 4; i++) { const a = t * 3.4 + (i / 4) * TAU; p.at(Cs(a) * 38, -4 + S(a) * 10, () => star(p, 0, 0, 8, { fill: "#ffd43b", w: 2 }), { sx: 0.8 + S(a) * 0.25 }); } },
  note: (p: Pen, t: number) => { for (const [x, d] of [[-24, 0], [24, 0.5]] as const) { const u = (t * 0.6 + d) % 1; p.at(x + S(u * 7) * 6, -4 - u * 34, () => { p.line([[5, 0], [5, -20], [14, -14]], { w: 3.4 }); p.ellipse(0, 0, 6, 4.6, { fill: INK, ink: false }); }, { alpha: Math.min(1, 3 * (1 - u)) }); } },
  rain: (p: Pen, t: number) => { p.at(0, -20, () => puffCloud(p, 58, 26, { fill: "#adb5bd", w: 2.6 })); for (let i = 0; i < 5; i++) { const u = (t * 1.6 + rnd(i)) % 1; p.line([[-20 + i * 10, -16 + u * 26], [-22 + i * 10, -9 + u * 26]], { w: 2.8, ink: "#4dabf7", alpha: 1 - u * 0.7 }); } },
  scribble: (p: Pen, t: number) => { const pts: Pt[] = []; for (let i = 0; i < 46; i++) pts.push([noise(i * 0.55, 3) * 24 + S(i * 1.1) * 12, -22 + noise(i * 0.55, 8) * 12 + Cs(i * 1.1) * 9]); p.at(0, 0, () => p.curve(pts, { w: 2.8 }), { rot: S(t * 5) * 4 }); },
  fire: (p: Pen, t: number) => { const f = (n: number) => S(t * 12 + n * 2) * 3; for (const [x, h] of [[-20, 24], [0, 36], [20, 26]] as const) p.blob([[x - 9, 4], [x - 9 + f(x), -h * 0.4], [x + f(x + 1), -h], [x + 9 + f(x + 2), -h * 0.45], [x + 8, 4]], { fill: "#ff922b", ink: C.orangeD, w: 2.4 }); },
  ghost: (p: Pen, t: number) => p.at(4 + S(t * 2) * 5, -26 + S(t * 1.4) * 4, () => { p.blob([[-13, 14], [-14, -8], [0, -22], [14, -8], [13, 14], [6, 9], [0, 15], [-6, 9]], { fill: "#f3f0ff", w: 2.4 }); p.dot(-5, -6, 2.2); p.dot(5, -6, 2.2); p.ellipse(0, 1, 2.4, 3.2, { fill: INK, ink: false }); }, { alpha: 0.9 }),
  sigh: (p: Pen, t: number) => { const u = (t * 0.7) % 1; p.at(42 + u * 22, 44, () => puff(p, 6 + u * 6, { fill: "#f1f3f5", w: 2.2 }), { alpha: 1 - u }); },
  shake: (p: Pen, t: number) => { for (const k of [-1, 1]) for (const i of [0, 1]) p.curve([[k * (46 + i * 9), 18], [k * (50 + i * 9 + S(t * 26) * 1.5), 27], [k * (46 + i * 9), 36], [k * (50 + i * 9), 45]], { w: 2.8 }); },
  check: (p: Pen, t: number) => p.at(0, -26, () => { p.ellipse(0, 0, 21, 21, { fill: "#69db7c" }); p.line([[-10, 0], [-3, 8], [11, -8]], { w: 6, ink: PAPER, taper: 0 }); }, { sx: 1 + S(t * 5) * 0.03 }),
  cross: (p: Pen, t: number) => p.at(0, -26, () => { p.ellipse(0, 0, 21, 21, { fill: "#ff6b6b" }); p.line([[-8, -8], [8, 8]], { w: 6, ink: PAPER, taper: 0 }); p.line([[8, -8], [-8, 8]], { w: 6, ink: PAPER, taper: 0 }); }, { rot: S(t * 12) * 4 }),
  money: (p: Pen, t: number) => { for (let i = 0; i < 3; i++) { const u = (t * 0.7 + i / 3) % 1; p.at(-20 + i * 20, 2 - u * 44, () => p.text(0, 0, "$", 26, C.greenD), { alpha: Math.min(1, 2.5 * (1 - u)) }); } },
} as const satisfies Record<string, (p: Pen, t: number) => unknown>;
export type Emote = keyof typeof EMOTES;
export const EMOTE_NAMES = Object.keys(EMOTES) as Emote[];
export const isEmote = (e: string): e is Emote => e in EMOTES;
export const drawEmote = (p: Pen, e: Emote, t: number): void => void EMOTES[e](p, t);

function twinkle(p: Pen, x: number, y: number, r: number, c: string): void {
  if (r < 0.6) return;
  star(p, x, y, r * 1.5, { fill: c, ink: false }, 4, 0.3);
}
function puff(p: Pen, r: number, s = {}): void {
  p.blob([[-r, r * 0.2], [-r * 0.7, -r * 0.7], [0, -r], [r * 0.8, -r * 0.6], [r, r * 0.3], [r * 0.4, r * 0.8], [-r * 0.5, r * 0.8]], s);
}
function puffCloud(p: Pen, w: number, h: number, s = {}): void {
  p.blob([[-w * 0.44, 0], [-w * 0.5, -h * 0.4], [-w * 0.24, -h * 0.75], [0, -h], [w * 0.28, -h * 0.78], [w * 0.5, -h * 0.4], [w * 0.42, 0]], s);
}

// ---- 特效：`u` 是播到哪了（0–1），`t` 是秒；原点是中心，r 是半径 ----

interface FxDef { seconds: number; draw: (p: Pen, u: number, t: number, r: number) => void; note: string }
const ring = (n: number, fn: (a: number, i: number) => void) => { for (let i = 0; i < n; i++) fn((i / n) * TAU - Math.PI / 2, i); };
const out = (u: number) => 1 - (1 - clamp(u)) ** 3;

const FX = {
  confetti: { seconds: 2.4, note: "paper confetti: success, launch", draw: (p, u, t, r) => { for (let i = 0; i < 46; i++) { const a = -Math.PI / 2 + (rnd(i) - 0.5) * 2.5; const v = r * (1.1 + rnd(i + 50) * 1.5); const x = Cs(a) * v * out(u * 1.6); const y = S(a) * v * out(u * 1.6) + u * u * r * 3.1; p.at(x + S(t * 6 + i) * 5, y, () => (i % 3 ? p.rect(-5, -3.4, 10, 6.8, 0, { fill: BRIGHT[i % 7], ink: false }) : p.ellipse(0, 0, 4.4, 4.4, { fill: BRIGHT[i % 7], ink: false })), { rot: t * 300 * (rnd(i + 9) - 0.5) + i * 40, sx: 1, sy: 0.35 + Math.abs(S(t * 8 + i)) * 0.65, alpha: clamp((1 - u) * 3) }); } } },
  sparkle: { seconds: 1.6, note: "twinkles: new, clean, magic", draw: (p, u, t, r) => { for (let i = 0; i < 9; i++) { const v = clamp(u * 1.7 - rnd(i) * 0.7); if (v > 0 && v < 1) twinkle(p, (spread(i) - 0.5) * r * 2.4, (spread(i * 3 + 1) - 0.5) * r * 2, S(v * Math.PI) * (9 + rnd(i) * 9), ["#fcc419", "#ffd43b", "#74c0fc"][i % 3]); } void t; } },
  hearts: { seconds: 2.2, note: "floating hearts", draw: (p, u, _t, r) => { for (let i = 0; i < 9; i++) { const v = clamp(u * 1.5 - rnd(i + 2) * 0.5); if (v > 0 && v < 1) heart(p, (spread(i) - 0.5) * r * 2 + S(v * 7 + i) * 7, r * 0.6 - v * r * 1.9, 7 + rnd(i + 5) * 7, { fill: "#ff6b6b", w: 2.2, alpha: clamp((1 - v) * 3) }); } } },
  poof: { seconds: 0.8, note: "puff of smoke: appears / disappears", draw: (p, u, _t, r) => ring(8, (a, i) => { const d = out(u) * r * (0.75 + rnd(i) * 0.3); p.at(Cs(a) * d, S(a) * d * 0.8, () => puff(p, r * 0.3 * (1 - u * 0.55), { fill: "#f1f3f5" }), { alpha: clamp((1 - u) * 2.4), rot: i * 50 }); }) },
  smoke: { seconds: 2.6, note: "smoke rising: overheated, broken", draw: (p, u, t, r) => { for (let i = 0; i < 6; i++) { const v = (t * 0.55 + i / 6) % 1; p.at(S(v * 5 + i) * r * 0.24, r * 0.3 - v * r * 1.7, () => puff(p, r * (0.14 + v * 0.26), { fill: "#ced4da", w: 2.4 }), { alpha: clamp((1 - v) * 1.6) * clamp((1 - u) * 5) * clamp(u * 8) }); } } },
  boom: { seconds: 1.1, note: "explosion: crash", draw: (p, u, _t, r) => { const k = spring(u * 2.4, 0.4) * clamp((1 - u) * 3.4); if (k > 0.02) p.at(0, 0, () => { star(p, 0, 0, r * 1.15, { fill: "#ff922b", ink: C.orangeD }, 11, 0.62); star(p, 0, 0, r * 0.75, { fill: "#ffe066", ink: false }, 9, 0.6); }, { sx: k, rot: u * 14 }); ring(9, (a, i) => { const d = r * (0.9 + out(u) * 1.1); p.line([[Cs(a + 0.2) * d, S(a + 0.2) * d], [Cs(a + 0.2) * (d + 18 * (1 - u)), S(a + 0.2) * (d + 18 * (1 - u))]], { w: 5, ink: C.orangeD, alpha: 1 - u }); void i; }); } },
  impact: { seconds: 0.6, note: "comic impact lines: hit, land, stop", draw: (p, u, _t, r) => ring(10, (a, i) => { const d = r * (0.72 + out(u) * 0.5); const l = r * 0.34 * (1 - u) * (i % 2 ? 0.7 : 1); p.line([[Cs(a) * d, S(a) * d], [Cs(a) * (d + l), S(a) * (d + l)]], { w: 5.4, alpha: 1 - u * u }); }) },
  shine: { seconds: 2, note: "rays behind something important", draw: (p, u, t, r) => ring(12, (a) => { const b = a + t * 0.5; p.poly([[Cs(b - 0.07) * r * 0.86, S(b - 0.07) * r * 0.86], [Cs(b - 0.12) * r * 1.35, S(b - 0.12) * r * 1.35], [Cs(b + 0.12) * r * 1.35, S(b + 0.12) * r * 1.35], [Cs(b + 0.07) * r * 0.86, S(b + 0.07) * r * 0.86]], { fill: "#ffe066", ink: false, alpha: clamp(u * 6) * clamp((1 - u) * 5) * 0.85 }); }) },
  lightning: { seconds: 0.9, note: "lightning strike: sudden, power", draw: (p, u, _t, r) => { if (u < 0.5 || (u > 0.58 && u < 0.72)) p.poly([[r * 0.18, -r * 1.6], [-r * 0.32, -r * 0.42], [-r * 0.04, -r * 0.46], [-r * 0.26, r * 0.5], [r * 0.38, -r * 0.66], [r * 0.08, -r * 0.62], [r * 0.42, -r * 1.6]], { fill: "#ffe066", ink: C.orangeD }); } },
  fire: { seconds: 2.6, note: "on fire: urgent, overloaded", draw: (p, u, t, r) => { const k = clamp(u * 6) * clamp((1 - u) * 6); for (const [x, h, d] of [[-0.55, 0.8, 0], [0.5, 0.9, 2], [-0.08, 1.25, 4]] as const) { const H = r * h * k; const f = (n: number) => S(t * 12 + d + n * 1.9) * H * 0.08; const X = x * r; const Y = r * 0.7; if (H > 3) { p.blob([[X - H * 0.32, Y - H * 0.16], [X - H * 0.28 + f(1), Y - H * 0.5], [X + f(3), Y - H + f(4)], [X + H * 0.22 + f(5), Y - H * 0.58], [X + H * 0.32, Y - H * 0.24], [X, Y]], { fill: "#ff922b", ink: C.orangeD, w: 2.6 }); p.blob([[X - H * 0.14, Y - H * 0.08], [X + f(1) * 0.6, Y - H * 0.52], [X + H * 0.14, Y - H * 0.12]], { fill: "#ffe066", ink: false }); } } } },
  rain: { seconds: 3, note: "rain over a sad scene", draw: (p, u, t, r) => { for (let i = 0; i < 22; i++) { const v = (t * 1.5 + rnd(i + 3)) % 1; const x = (spread(i) - 0.5) * r * 2.6; p.line([[x, -r + v * r * 2], [x - 4, -r + v * r * 2 + 15]], { w: 3.2, ink: "#4dabf7", alpha: clamp(u * 5) * clamp((1 - u) * 5) * 0.9 }); } } },
  snow: { seconds: 3, note: "snow: cold, frozen", draw: (p, u, t, r) => { for (let i = 0; i < 20; i++) { const v = (t * 0.4 + rnd(i + 3)) % 1; p.dot((spread(i) - 0.5) * r * 2.6 + S(t * 2 + i) * 8, -r + v * r * 2, 3 + rnd(i) * 3.4, "#a5d8ff"); } void u; } },
  money: { seconds: 2.2, note: "coins raining: earn, cost", draw: (p, u, t, r) => { for (let i = 0; i < 12; i++) { const v = clamp(u * 1.5 - rnd(i) * 0.5); if (v <= 0 || v >= 1) continue; p.at((spread(i) - 0.5) * r * 2.3, -r * 1.2 + v * v * r * 2.2, () => { p.ellipse(0, 0, 11, 11, { fill: "#ffd43b", w: 2.4 }); p.text(0, 0.6, "$", 13, C.orangeD); }, { sx: Math.max(0.2, Math.abs(Cs(t * 5 + i))), sy: 1, alpha: clamp((1 - v) * 5) }); } } },
  notes: { seconds: 2.4, note: "music notes", draw: (p, u, _t, r) => { for (let i = 0; i < 6; i++) { const v = clamp(u * 1.4 - i * 0.07); if (v <= 0 || v >= 1) continue; p.at((i - 2.5) * r * 0.36 + S(v * 7 + i) * 9, r * 0.5 - v * r * 1.7, () => { p.line([[7, 0], [7, -28], [19, -20]], { w: 4, ink: BRIGHT[i] }); p.ellipse(0, 0, 8, 6, { fill: BRIGHT[i], ink: false }); }, { alpha: clamp((1 - v) * 3) }); } } },
  speed: { seconds: 0.9, note: "speed lines: fast", draw: (p, u, _t, r) => { for (let i = 0; i < 6; i++) { const v = clamp(u * 1.5 - rnd(i) * 0.5); const y = -r * 0.7 + i * r * 0.28; p.line([[r * (0.9 - v * 2.2), y], [r * (0.9 - v * 2.2) - r * 0.9 * S(v * Math.PI), y]], { w: 4.4, ink: "#868e96" }); } } },
  ripple: { seconds: 1.4, note: "rings spreading: signal, impact", draw: (p, u, _t, r) => { for (let i = 0; i < 3; i++) { const v = clamp(u * 1.6 - i * 0.24); if (v > 0 && v < 1) p.ellipse(0, 0, r * (0.3 + v), r * (0.3 + v), { w: 4.4, ink: C.blueD, alpha: 1 - v }); } } },
  fireworks: { seconds: 2.6, note: "fireworks: big celebration", draw: (p, u, _t, r) => { for (const [x, y, d, c] of [[-0.8, -0.3, 0, 0], [0.7, -0.6, 0.2, 4], [0, 0.15, 0.4, 2]] as const) { const v = clamp((u - d) / 0.55); if (v <= 0 || v >= 1) continue; ring(14, (a, i) => { const R = r * 0.72 * out(v); const g = v * v * r * 0.24; p.line([[x * r + Cs(a) * R * mix(0.55, 1, v), y * r + S(a) * R * mix(0.55, 1, v) + g], [x * r + Cs(a) * R, y * r + S(a) * R + g]], { w: 4.4, ink: BRIGHT[(i % 2 ? c : c + 1) % 7], alpha: clamp((1 - v) * 2) }); p.dot(x * r + Cs(a) * R, y * r + S(a) * R + g, 3.4 * (1 - v), BRIGHT[c]); }); } } },
  angry: { seconds: 1.4, note: "scribbled fury cloud", draw: (p, u, t, r) => { const pts: Pt[] = []; const n = Math.max(4, Math.floor(80 * clamp(u * 2.2))); for (let i = 0; i < n; i++) pts.push([noise(i * 0.5, 3) * r * 0.75 + S(i * 1.1) * r * 0.3, noise(i * 0.5, 8) * r * 0.4 + Cs(i * 1.1) * r * 0.24]); p.at(S(t * 30) * 2, 0, () => p.curve(pts, { w: 3.6 }), { alpha: clamp((1 - u) * 4) }); } },
} as const satisfies Record<string, FxDef>;
export type FxKind = keyof typeof FX;
export const FX_NAMES = Object.keys(FX) as FxKind[];
export const isFx = (k: string): k is FxKind => k in FX;
export const fxSeconds = (k: FxKind): number => FX[k].seconds;
export const fxNote = (k: FxKind): string => FX[k].note;
/** `u` 播到哪（0–1），`t` 秒，`r` 半径。 */
export const drawFx = (p: Pen, k: FxKind, u: number, t: number, r: number): void => (FX[k] as FxDef).draw(p, u, t, r);

// ---- 气泡 ----

export type BubbleKind = "speech" | "thought" | "shout" | "whisper";
/**
 * 气泡：框在 (x, y, w, h)，尾巴指向 `to`。文字由外面自己排（要量字宽）。
 * `u` 是冒出来的进度（弹簧），0 = 没有。
 */
export function drawBubble(p: Pen, kind: BubbleKind, box: { x: number; y: number; w: number; h: number }, to: Pt, t: number, color: string = PAPER): void {
  const { x, y, w, h } = box;
  const [cx, cy] = [x + w / 2, y + h / 2];
  if (kind === "thought") {
    const pts: Pt[] = [];
    const n = Math.max(9, Math.round((w + h) / 44));
    for (let i = 0; i < n; i++) {
      const a = (i / n) * TAU;
      const b = ((i + 0.5) / n) * TAU;
      const e = (q: number, k: number): Pt => [cx + Math.sign(Cs(q)) * Math.abs(Cs(q)) ** 0.75 * (w / 2 + 8) * k, cy + Math.sign(S(q)) * Math.abs(S(q)) ** 0.75 * (h / 2 + 8) * k];
      pts.push(e(a, 0.985), e(b, 1.1 + S(t * 1.7 + i) * 0.012));
    }
    p.blob(pts, { fill: color });
    const from: Pt = [mix(cx, to[0], 0.12), to[1] > cy ? y + h + 12 : y - 12];
    for (const [k, r] of [[0.28, 8], [0.62, 5.4], [0.9, 3.4]] as const) p.ellipse(mix(from[0], to[0], k), mix(from[1], to[1], k) + S(t * 2.4 + k * 4) * 1.6, r, r * 0.86, { fill: color, w: 2.6 });
    return;
  }
  if (kind === "shout") {
    const pts: Pt[] = [];
    const n = Math.max(11, Math.round((w + h) / 26));
    const aim = Math.atan2(to[1] - cy, to[0] - cx);
    for (let i = 0; i < n * 2; i++) {
      const a = aim + (i / (n * 2)) * TAU;
      const k = i % 2 ? 1 : 1.2 + rnd(i) * 0.1;
      pts.push(i === 0 ? [mix(cx, to[0], 0.9), mix(cy, to[1], 0.9)] : [cx + Math.sign(Cs(a)) * Math.abs(Cs(a)) ** 0.7 * (w / 2 + 6) * k, cy + Math.sign(S(a)) * Math.abs(S(a)) ** 0.7 * (h / 2 + 6) * k]);
    }
    p.poly(pts, { fill: color, w: 3.6 });
    return;
  }
  // 圆角框 + 尾巴，一笔画成。
  const r = Math.min(20, h / 2, w / 2);
  const side = Math.abs(to[1] - cy) * w > Math.abs(to[0] - cx) * h ? (to[1] > cy ? "b" : "t") : to[0] > cx ? "r" : "l";
  const o: Pt[] = [];
  const corner = (qx: number, qy: number, a0: number) => { for (let i = 0; i <= 5; i++) { const a = ((a0 + i * 18) * Math.PI) / 180; o.push([qx + Cs(a) * r, qy + S(a) * r]); } };
  const tipAt = (k: number) => clamp(k, r + 8, 1e6);
  const tail = (s: string) => {
    if (s !== side) return;
    const reach: Pt = [to[0], to[1]];
    if (side === "b" || side === "t") {
      const c = clamp(mix(cx, to[0], 0.55), x + tipAt(0) + 4, x + w - tipAt(0) - 4);
      const q: Pt[] = [[c + 11, side === "b" ? y + h : y], reach, [c - 11, side === "b" ? y + h : y]];
      o.push(...(side === "b" ? q : q.reverse()));
    } else {
      const c = clamp(mix(cy, to[1], 0.55), y + r + 6, y + h - r - 6);
      const q: Pt[] = [[side === "r" ? x + w : x, c - 9], reach, [side === "r" ? x + w : x, c + 9]];
      o.push(...(side === "r" ? q : q.reverse()));
    }
  };
  tail("t");
  corner(x + w - r, y + r, -90);
  tail("r");
  corner(x + w - r, y + h - r, 0);
  tail("b");
  corner(x + r, y + h - r, 90);
  tail("l");
  corner(x + r, y + r, 180);
  if (kind === "whisper") {
    p.poly(o, { fill: color, ink: false });
    for (let i = 0; i < o.length; i++) { const [a, b] = [o[i], o[(i + 1) % o.length]]; const n = Math.max(1, Math.round(Math.hypot(b[0] - a[0], b[1] - a[1]) / 12)); for (let j = 0; j < n; j++) p.line([[mix(a[0], b[0], j / n), mix(a[1], b[1], j / n)], [mix(a[0], b[0], (j + 0.55) / n), mix(a[1], b[1], (j + 0.55) / n)]], { w: 2.6 }); }
  } else p.poly(o, { fill: color });
}

// ---- 整体的动作：给任何东西加上（人、物件、文字、框） ----

export interface Moved { x: number; y: number; sx: number; sy: number; rot: number }
const STILL: Moved = { x: 0, y: 0, sx: 1, sy: 1, rot: 0 };
type Move = { seconds: number; loop?: boolean; fn: (u: number, t: number) => Partial<Moved>; note: string };
const MOTIONS = {
  shake: { seconds: 0.7, fn: (u) => ({ x: S(u * TAU * 5) * 9 * (1 - u) }), note: "shakes side to side: no, error" },
  nod: { seconds: 0.8, fn: (u) => ({ y: Math.max(0, S(u * TAU * 2)) * 9, rot: S(u * TAU * 2) * 3 }), note: "nods: yes" },
  jump: { seconds: 0.75, fn: (u) => { const k = u < 0.18 ? 0 : S(((u - 0.18) / 0.64) * Math.PI); const q = u < 0.18 ? u / 0.18 : u > 0.82 ? (1 - u) / 0.18 : 0; return { y: -Math.max(0, k) * 46, sy: 1 - q * 0.2 + Math.max(0, k) * 0.05, sx: 1 + q * 0.16 }; }, note: "one jump with squash" },
  bounce: { seconds: 1.4, fn: (u) => { const k = Math.abs(S(u * Math.PI * 3)) * (1 - u); return { y: -k * 44, sy: 1 - (1 - Math.min(1, k * 8)) * 0.12 * (1 - u), sx: 1 + (1 - Math.min(1, k * 8)) * 0.1 * (1 - u) }; }, note: "bounces and settles" },
  pop: { seconds: 0.5, fn: (u) => { const k = 1 + S(u * Math.PI) * 0.24 * (1 - u * 0.4); return { sx: k, sy: k }; }, note: "swells once" },
  spin: { seconds: 0.9, fn: (u) => ({ rot: smooth(u) * 360 }), note: "one full turn" },
  flip: { seconds: 0.7, fn: (u) => ({ sx: Cs(smooth(u) * TAU) || 0.02 }), note: "flips like a card" },
  wobble: { seconds: 1.1, fn: (u) => ({ rot: S(u * TAU * 3) * 13 * (1 - u) }), note: "wobbles" },
  tada: { seconds: 1, fn: (u) => ({ sx: 1 + S(u * Math.PI) * 0.2, sy: 1 + S(u * Math.PI) * 0.2, rot: S(u * TAU * 4) * 6 * S(u * Math.PI) }), note: "ta-da!" },
  squash: { seconds: 0.6, fn: (u) => { const k = S(u * Math.PI * 2) * (1 - u) * 0.3; return { sy: 1 - k, sx: 1 + k }; }, note: "squashed and springs back" },
  recoil: { seconds: 0.7, fn: (u) => ({ x: -S(Math.min(1, u * 1.6) * Math.PI) * 26 * (1 - u * 0.4), rot: -S(Math.min(1, u * 1.6) * Math.PI) * 11 }), note: "knocked back" },
  drop: { seconds: 0.8, fn: (u) => ({ y: u < 0.45 ? -(1 - (u / 0.45) ** 2) * 220 : -Math.abs(S(((u - 0.45) / 0.55) * Math.PI * 2)) * 20 * (1 - u), sy: u > 0.45 && u < 0.56 ? 0.84 : 1, sx: u > 0.45 && u < 0.56 ? 1.12 : 1 }), note: "falls into place" },
  float: { seconds: 2.4, loop: true, fn: (_u, t) => ({ y: S(t * 2.2) * 7, rot: S(t * 1.5) * 2 }), note: "drifts gently" },
  sway: { seconds: 2.4, loop: true, fn: (_u, t) => ({ rot: S(t * 2.6) * 6 }), note: "sways" },
  heartbeat: { seconds: 2, loop: true, fn: (_u, t) => { const q = (t * 1.3) % 1; const k = 1 + (q < 0.16 ? S((q / 0.16) * Math.PI) * 0.13 : q < 0.36 ? S(((q - 0.2) / 0.16) * Math.PI) * 0.09 * (q > 0.2 ? 1 : 0) : 0); return { sx: k, sy: k }; }, note: "beats" },
  tremble: { seconds: 1.4, loop: true, fn: (_u, t) => ({ x: S(t * 47) * 2.4, y: Cs(t * 53) * 1.6 }), note: "trembles: overloaded, afraid" },
} as const satisfies Record<string, Move>;
export type Motion = keyof typeof MOTIONS;
export const MOTION_NAMES = Object.keys(MOTIONS) as Motion[];
export const isMotion = (m: string): m is Motion => m in MOTIONS;
export const motionSeconds = (m: Motion): number => MOTIONS[m].seconds;
export const motionLoops = (m: Motion): boolean => !!(MOTIONS[m] as Move).loop;
export const motionNote = (m: Motion): string => MOTIONS[m].note;
/** 播到 `u`（0–1），`t` 秒；做完就回到原样。 */
export const movedBy = (m: Motion, u: number, t: number): Moved => (u <= 0 || u >= 1 ? STILL : { ...STILL, ...(MOTIONS[m] as Move).fn(u, t) });
