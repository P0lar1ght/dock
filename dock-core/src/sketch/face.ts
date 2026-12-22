// 表情：眼睛、眉毛、嘴、脸红、汗、泪。数值能过渡；形状换的时候借一次眨眼遮过去。

import { C, INK, PAPER, clamp, mix, type Pen, type Pt } from "./ink.ts";

export type EyeShape = "oval" | "wide" | "happy" | "shut" | "line" | "cross" | "heart" | "star" | "spiral" | "half" | "squint";

export interface Face {
  eyes: EyeShape;
  /** 睁多大（1 = 平常）。 */
  open: number;
  /** 眉毛：抬多高、内端往下压多少（正 = 生气，负 = 发愁）。两边可以不一样。 */
  brow: number; slant: number; brow2: number;
  /** 嘴：弯（1 笑 −1 哭）、张多大、多宽、往一边撇。 */
  smile: number; gape: number; width: number; skew: number;
  mouth: "line" | "wavy" | "teeth" | "tongue" | "cat";
  blush: number; sweat: number; tears: number;
  /** 眼前一黑：上半张脸发青。 */
  gloom: number;
}
const CALM: Face = { eyes: "oval", open: 1, brow: 0, slant: 0, brow2: 0, smile: 0.35, gape: 0, width: 1, skew: 0, mouth: "line", blush: 0.35, sweat: 0, tears: 0, gloom: 0 };

/** 情绪 → 脸 + 头顶的记号（没有写空）。 */
const MOODS = {
  calm: [{}, ""],
  happy: [{ smile: 0.95, gape: 0.35, brow: 2, blush: 0.7 }, ""],
  joy: [{ eyes: "happy", smile: 1, gape: 0.95, width: 1.15, brow: 4, blush: 1 }, "sparkle"],
  proud: [{ eyes: "shut", smile: 0.9, brow: 3, width: 0.95, blush: 0.6 }, "sparkle"],
  love: [{ eyes: "heart", smile: 1, gape: 0.6, blush: 1, brow: 3 }, "hearts"],
  star: [{ eyes: "star", smile: 1, gape: 0.85, brow: 4, blush: 0.8 }, "sparkle"],
  wink: [{ eyes: "oval", smile: 0.85, skew: 0.35, brow: 1, brow2: 3, blush: 0.6 }, ""],
  smug: [{ eyes: "half", smile: 0.6, skew: 0.8, brow: 0, brow2: 6, width: 0.85 }, ""],
  curious: [{ open: 1.18, brow: 5, brow2: 2, smile: 0.25, gape: 0.12, width: 0.6 }, "?"],
  thinking: [{ eyes: "oval", open: 0.86, brow: 1, brow2: 5, slant: 1, smile: -0.1, skew: 0.55, width: 0.7 }, "dots"],
  confused: [{ open: 1.05, brow: 1, brow2: 6, slant: -2, smile: -0.2, mouth: "wavy", width: 0.95 }, "?"],
  surprised: [{ eyes: "wide", open: 1, brow: 8, smile: 0, gape: 0.75, width: 0.5, blush: 0 }, "!"],
  shocked: [{ eyes: "wide", open: 1.2, brow: 9, slant: -4, smile: -0.5, gape: 1, width: 0.95, blush: 0, sweat: 0.7, gloom: 0.7 }, "!"],
  worried: [{ brow: 3, slant: -6, smile: -0.45, width: 0.75, sweat: 0.8, blush: 0 }, "sweat"],
  scared: [{ eyes: "wide", open: 1.05, brow: 6, slant: -7, mouth: "teeth", gape: 0.45, smile: -0.4, width: 1.05, sweat: 1, blush: 0, gloom: 0.85 }, "shake"],
  sad: [{ open: 0.9, brow: 2, slant: -7, smile: -0.85, width: 0.8, blush: 0 }, "rain"],
  crying: [{ eyes: "shut", brow: 3, slant: -8, smile: -1, gape: 0.75, width: 1.1, tears: 1, blush: 0.6 }, ""],
  angry: [{ open: 0.82, brow: -3, slant: 9, smile: -0.8, width: 0.95, blush: 0.5 }, "anger"],
  furious: [{ open: 0.8, brow: -4, slant: 11, mouth: "teeth", gape: 0.7, smile: -0.5, width: 1.2, blush: 1 }, "steam"],
  annoyed: [{ eyes: "half", brow: -1, slant: 4, smile: -0.4, skew: 0.35, width: 0.75 }, "scribble"],
  tired: [{ eyes: "half", open: 0.7, brow: 0, slant: -4, smile: -0.3, width: 0.65, blush: 0, gloom: 0.3 }, "sigh"],
  sleepy: [{ eyes: "shut", brow: 2, smile: 0.1, gape: 0.25, width: 0.45, blush: 0.4 }, "zzz"],
  dizzy: [{ eyes: "spiral", brow: 4, slant: -4, mouth: "wavy", smile: -0.2, width: 1 }, "stars"],
  dead: [{ eyes: "cross", brow: 2, mouth: "tongue", smile: 0.1, gape: 0.2, width: 0.9, blush: 0, gloom: 0.4 }, "ghost"],
  determined: [{ open: 0.95, brow: -2, slant: 7, smile: 0.45, width: 0.9 }, ""],
  shy: [{ eyes: "happy", brow: 3, slant: -4, smile: 0.4, mouth: "wavy", width: 0.55, blush: 1.3 }, "sweat"],
  silly: [{ eyes: "squint", smile: 1, gape: 0.5, mouth: "tongue", blush: 1, brow: 4 }, "note"],
  cat: [{ smile: 0.8, mouth: "cat", blush: 0.8, open: 1.05 }, ""],
} as const satisfies Record<string, readonly [Partial<Face>, string]>;

export type Mood = keyof typeof MOODS;
export const MOOD_NAMES = Object.keys(MOODS) as Mood[];
export const isMood = (m: string): m is Mood => m in MOODS;
export const faceOf = (m: Mood): Face => ({ ...CALM, ...MOODS[m][0] });
/** 这种情绪头顶冒什么。 */
export const emoteOf = (m: Mood): string => MOODS[m][1];

export function mixFace(a: Face, b: Face, k: number): Face {
  if (k <= 0) return a;
  if (k >= 1) return b;
  const late = k < 0.5 ? a : b;
  const out = { ...late };
  for (const key of ["open", "brow", "slant", "brow2", "smile", "gape", "width", "skew", "blush", "sweat", "tears", "gloom"] as const) out[key] = mix(a[key], b[key], k);
  // 换眼睛的样子：正好在中间眨一下。
  if (a.eyes !== b.eyes) out.open *= clamp(Math.abs(k - 0.5) * 5);
  return out;
}

export interface FaceLook {
  /** 眼珠往哪看（−1–1）。 */
  look: Pt;
  /** 嘴跟着说话张合（0–1）。 */
  talk: number;
  /** 眨眼（0 睁 1 闭）。 */
  blink: number;
  /** 秒：泪、汗在动。 */
  t: number;
  /** 眨一只眼。 */
  wink?: boolean;
}

/** 在 (0,0) 为脸中心、半径约 36 的头上画五官。`turn` 把五官往一边推。 */
export function drawFace(p: Pen, face: Face, { look, talk, blink, t, wink }: FaceLook, turn = 0): void {
  const dx = turn * 11;
  const far = 1 - Math.abs(turn) * 0.16;
  const spread = 12.5;
  const eyeY = 1;
  const eyeX = (side: -1 | 1) => dx + side * spread * (Math.sign(turn) === side ? far : 1);

  if (face.gloom > 0.02) for (let i = -3; i <= 3; i++) p.line([[dx + i * 6.5, -27 + Math.abs(i) * 2], [dx + i * 6.5, -27 + Math.abs(i) * 2 + 15 * face.gloom]], { ink: "#74a0d4", w: 1.7, alpha: 0.75 * face.gloom });
  if (face.blush > 0.02) for (const side of [-1, 1] as const) p.ellipse(dx * 0.9 + side * 22, 12, 6.2, 3.7, { fill: "#ffc4c4", ink: false, alpha: Math.min(0.95, face.blush * 0.75) });

  for (const side of [-1, 1] as const) {
    const x = eyeX(side);
    const shutThis = wink && side === 1;
    const open = face.open * (1 - blink);
    const kind: EyeShape = shutThis ? "happy" : face.eyes;
    const px = look[0] * 3.4;
    const py = look[1] * 3;
    if (open < 0.18 && kind !== "happy" && kind !== "shut" && kind !== "cross" && kind !== "squint") {
      p.curve([[x - 5, eyeY + 1], [x, eyeY + 2.6], [x + 5, eyeY + 1]], { w: 2.6, rough: 0.3 });
    } else
      switch (kind) {
        case "oval":
          p.ellipse(x + px, eyeY + py, 4.8, 7.3 * open, { fill: INK, ink: false, rough: 0.3 });
          p.dot(x + px + 1.5, eyeY + py - 3 * open, 1.8, PAPER);
          break;
        case "wide":
          p.ellipse(x, eyeY, 8.2, 9.6 * open, { fill: PAPER, w: 2.2, rough: 0.5 });
          p.dot(x + px * 0.9, eyeY + py * 0.9, 2.5);
          break;
        case "half":
          p.ellipse(x + px, eyeY + py * 0.4 + 1.8, 4.8, 4.6 * open, { fill: INK, ink: false, rough: 0.3 });
          p.line([[x - 6.8, eyeY - 2.2], [x + 6.8, eyeY - 2.2]], { w: 2.6, rough: 0.3 });
          break;
        case "happy":
          p.curve([[x - 6.2, eyeY + 3], [x, eyeY - 4.6], [x + 6.2, eyeY + 3]], { w: 3, rough: 0.3 });
          break;
        case "shut":
          p.curve([[x - 6.2, eyeY - 1], [x, eyeY + 3.6], [x + 6.2, eyeY - 1]], { w: 3, rough: 0.3 });
          break;
        case "squint":
          p.line([[x - side * -5, eyeY - 5], [x - side * 4.5, eyeY], [x - side * -5, eyeY + 5]], { w: 3, rough: 0.3 });
          break;
        case "line":
          p.line([[x - 5, eyeY], [x + 5, eyeY]], { w: 2.8, rough: 0.3 });
          break;
        case "cross":
          p.line([[x - 5, eyeY - 5], [x + 5, eyeY + 5]], { w: 3, rough: 0.3 });
          p.line([[x + 5, eyeY - 5], [x - 5, eyeY + 5]], { w: 3, rough: 0.3 });
          break;
        case "heart":
          p.at(x, eyeY, () => heart(p, 0, 0, 7.6 * (1 + 0.1 * Math.sin(t * 7)), { fill: C.redD, ink: false }));
          break;
        case "star":
          p.at(x, eyeY, () => star(p, 0, 0, 8.6, { fill: C.yellowD, ink: false }), { rot: Math.sin(t * 3) * 12 });
          break;
        case "spiral": {
          const pts: Pt[] = [];
          for (let i = 0; i <= 26; i++) {
            const a = (i / 26) * Math.PI * 4.6 + t * 5 * side;
            pts.push([x + Math.cos(a) * (i / 26) * 8, eyeY + Math.sin(a) * (i / 26) * 8]);
          }
          p.raw(pts, false, { w: 2, rough: 0.2 });
          break;
        }
      }
    // 眉毛：内端压下 = 生气，抬起 = 发愁。
    const lift = side === 1 ? face.brow + face.brow2 : face.brow;
    const y = -12.5 - lift * 0.9 - (face.eyes === "wide" ? 3 : 0);
    const inner = face.slant * 0.55;
    p.curve([[x - side * 6.2, y + inner], [x, y - 1.8 + inner * 0.1], [x + side * 6.6, y - inner * 0.55 + 0.6]], { w: 2.9, rough: 0.35, taper: 0.7 });
  }

  // 嘴
  const mx = dx * 1.05 + face.skew * 4;
  const my = 16.5;
  const w = 9.4 * face.width;
  const gape = Math.max(face.gape, talk * 0.85 + (talk > 0 ? face.gape * 0.25 : 0));
  const up = face.smile * 5;
  if (face.mouth === "cat") {
    p.curve([[mx - 9, my - 2], [mx - 4.6, my + 2.4], [mx, my - 1.4], [mx + 4.6, my + 2.4], [mx + 9, my - 2]], { w: 2.5, rough: 0.3 });
  } else if (gape > 0.1) {
    const h = 3 + gape * 12;
    const top = my - up * 0.65;
    const shape: Pt[] =
      face.smile > 0.3
        ? [[mx - w, top], [mx, top + 1.6], [mx + w, top], [mx + w * 0.72, my + h * 0.6], [mx, my + h * 0.92], [mx - w * 0.72, my + h * 0.6]]
        : face.smile < -0.3
          ? [[mx - w, my + h * 0.62], [mx - w * 0.6, my - h * 0.16], [mx, my - h * 0.36], [mx + w * 0.6, my - h * 0.16], [mx + w, my + h * 0.62], [mx, my + h * 0.36]]
          : [[mx - w * 0.72, my], [mx, my - h * 0.5], [mx + w * 0.72, my], [mx, my + h * 0.62]];
    p.blob(shape, { fill: face.mouth === "teeth" ? PAPER : "#7a2436", w: 2.4, rough: 0.3 });
    if (face.mouth === "teeth") {
      p.line([[mx - w * 0.86, my + h * 0.14], [mx + w * 0.86, my + h * 0.14]], { w: 1.4, rough: 0.3 });
      for (const k of [-0.42, 0, 0.42]) p.line([[mx + w * k, my - h * 0.22], [mx + w * k, my + h * 0.44]], { w: 1.4, rough: 0.2 });
    } else if (h > 7) p.ellipse(mx, my + h * (face.smile > 0.3 ? 0.62 : 0.3), w * 0.42, h * 0.2, { fill: "#ff8787", ink: false, rough: 0.3 });
    if (face.mouth === "tongue") p.blob([[mx + 1, my + h * 0.5], [mx + 8, my + h * 0.5], [mx + 8, my + h * 0.5 + 7], [mx + 3, my + h * 0.5 + 7]], { fill: "#ff8787", w: 2, rough: 0.3 });
  } else if (face.mouth === "wavy") {
    p.curve([[mx - w, my + 1], [mx - w * 0.5, my - 2.4], [mx, my + 1.6], [mx + w * 0.5, my - 2.4], [mx + w, my + 1]], { w: 2.5, rough: 0.3 });
  } else {
    p.curve([[mx - w, my - up * 0.55 - face.skew], [mx, my + up * 0.62], [mx + w, my - up * 0.55 - face.skew * 3.4]], { w: 2.7, rough: 0.3 });
  }

  if (face.tears > 0.05)
    for (const side of [-1, 1] as const) {
      const x = eyeX(side) + side * 3;
      p.blob([[x - 2.5, 5], [x + 2.5, 5], [x + side * 4 + 3, 20], [x + side * 4 + 2, 31], [x + side * 4 - 4, 31], [x + side * 3 - 3, 20]], { fill: "#a5d8ff", ink: C.blueD, w: 1.5, alpha: face.tears });
      p.dot(x + side * 5, 34 + ((t * 22 + side * 5) % 12), 2.2, "#74c0fc");
    }
  if (face.sweat > 0.05) {
    const y = -14 + ((t * 9) % 9);
    drop(p, 29 + dx * 0.3, y, 4.6, { alpha: face.sweat });
  }
}

export function heart(p: Pen, x: number, y: number, r: number, s = {}): void {
  p.blob([[x, y + r], [x - r * 0.95, y + r * 0.05], [x - r * 0.62, y - r * 0.72], [x, y - r * 0.28], [x + r * 0.62, y - r * 0.72], [x + r * 0.95, y + r * 0.05]], s);
}
export function star(p: Pen, x: number, y: number, r: number, s = {}, n = 5, inner = 0.45): void {
  const pts: Pt[] = [];
  for (let i = 0; i < n * 2; i++) {
    const a = -Math.PI / 2 + (i / (n * 2)) * Math.PI * 2;
    const k = i % 2 ? r * inner : r;
    pts.push([x + Math.cos(a) * k, y + Math.sin(a) * k]);
  }
  p.poly(pts, s);
}
export function drop(p: Pen, x: number, y: number, r: number, s = {}): void {
  p.blob([[x, y - r * 1.7], [x + r * 0.75, y - r * 0.1], [x, y + r * 0.85], [x - r * 0.75, y - r * 0.1]], { fill: "#a5d8ff", ink: C.blueD, w: 1.6, rough: 0.4, ...s });
}
