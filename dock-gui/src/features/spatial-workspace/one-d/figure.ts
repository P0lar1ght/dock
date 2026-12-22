// 1D 舞台左边的小人：关节角定姿势，每帧画成一段 SVG。脚底中点在原点。
// 会话节点上的小人（../figure.ts）是固定素材，不会动；这里的要走路、拿放大镜、举手。

import { INK, CARD_BG, ex } from "../theme";
import { clamp, mix, ring, roughPath, stroke, wobble, type Pt } from "./ink";

/** 0 = 垂下，90 = 向右，180 = 朝上。最后一个是右前臂伸多长。 */
export type Pose = readonly [lean: number, armL: number, foreL: number, armR: number, foreR: number, legL: number, shinL: number, legR: number, shinR: number, tilt: number, reach: number];
export const POSE = {
  stand: [0, -26, -12, 26, 12, -13, -6, 13, 6, 0, 1],
  think: [3, -22, 55, 38, 196, -13, -6, 13, 6, 9, 1],
  look: [6, -24, -8, 74, 104, -15, -6, 17, 10, 7, 1],
  read: [3, 22, 92, 40, 102, -13, -6, 13, 6, 13, 1],
  write: [7, -20, 30, 52, 92, -16, -6, 18, 8, 12, 1],
  list: [-6, -80, -108, 24, 10, -17, -8, 13, 6, -8, 1],
  send: [5, -34, -20, 84, 96, -16, -4, 18, 8, 5, 1],
  ask: [0, -24, -10, 116, 176, -13, -6, 13, 6, 3, 1.8],
  wait: [0, -50, 34, 50, -34, -11, -5, 11, 5, 0, 1],
  oops: [-3, -120, 164, 120, -164, -15, -6, 15, 6, -7, 1],
  cheer: [0, -124, -152, 124, 152, -20, -10, 20, 10, 0, 1],
} as const satisfies Record<string, Pose>;
export type PoseName = keyof typeof POSE;
export type Face = "ok" | "left" | "right" | "down" | "joy" | "sad" | "o";
export type Prop = "" | "lens" | "paper" | "pencil" | "note";

export const mixPose = (a: Pose, b: Pose, p: number): Pose => a.map((v, i) => mix(v, b[i], p)) as unknown as Pose;

const DEG = Math.PI / 180;
const dir = (a: number, l: number): Pt => [Math.sin(a * DEG) * l, Math.cos(a * DEG) * l];
/** 眼睛往哪边看（相对头的中心）。 */
const LOOK: Record<Face, number> = { left: -4, right: 4, down: 2, ok: 1.5, joy: 1.5, sad: 1.5, o: 1.5 };

/** 铅笔：笔尖在原点，笔身朝右上。 */
export const PENCIL = `<g stroke="${INK}" stroke-width="1.3" stroke-linejoin="round" transform="rotate(-45)"><path d="M0 0 L7 -3.4 L7 3.4 Z" fill="${ex("#ffe8cc")}"/><path d="M0 0 L2.6 -1.3 L2.6 1.3 Z" fill="${INK}"/><path d="M7 -3.4 L27 -3.6 L27 3.6 L7 3.4 Z" fill="${ex("#ffd43b")}"/><path d="M27 -3.6 L32 -3.4 Q34 0 32 3.4 L27 3.6 Z" fill="${ex("#ffa8a8")}"/></g>`;

export interface FigureLook {
  face: Face;
  prop: Prop;
  /** 线条的 seed：在动时每拍换一个（抖），停下来定住。 */
  seed: number;
  /** 走路的幅度 0–1、步子走到哪（弧度）。 */
  walk: number;
  phase: number;
  /** 秒：眨眼、拿笔的手抖用；停下来给 0。 */
  t: number;
  width?: number;
}

export function figureSvg(pose: Pose, { face, prop, seed, walk, phase, t, width = 2 }: FigureLook): string {
  const [lean, armL, foreL, armR, foreR, legL, shinL, legR, shinR, tilt, reach] = pose;
  const s = Math.sin(phase) * walk;
  const pen = { color: INK, width };
  const hip: Pt = [0, -38 + Math.abs(s) * 2.5];
  const neck: Pt = [Math.sin(lean * DEG) * 34, hip[1] - 34];
  const shoulder: Pt = [neck[0] * 0.92, neck[1] + 5];
  /** 两截的肢体；控制点往关节外推一点，弯才看得出来。 */
  const limb = (from: Pt, a1: number, l1: number, a2: number, l2: number, n: number) => {
    const u = dir(a1, l1);
    const v = dir(a2, l2);
    const joint: Pt = [from[0] + u[0], from[1] + u[1]];
    const end: Pt = [joint[0] + v[0], joint[1] + v[1]];
    const pull: Pt = [joint[0] * 1.5 - (from[0] + end[0]) * 0.25, joint[1] * 1.5 - (from[1] + end[1]) * 0.25];
    return { d: wobble([from, pull, end], seed * 10 + n, 0.9), end };
  };
  const left = limb(shoulder, armL - s * 22, 19, foreL - s * 22, 18, 1);
  const right = limb(shoulder, armR + s * 22, 19, foreR + s * 22, 18 * reach, 2);
  const stepL = limb(hip, mix(legL, s * 30, walk), 20, mix(shinL, s * 30 - Math.max(0, Math.cos(phase)) * 26 * walk, walk), 19, 3);
  const stepR = limb(hip, mix(legR, -s * 30, walk), 20, mix(shinR, -s * 30 - Math.max(0, -Math.cos(phase)) * 26 * walk, walk), 19, 4);
  const head: Pt = [neck[0] + Math.sin((tilt + lean) * DEG) * 17, neck[1] - Math.cos((tilt + lean) * DEG) * 17];

  let g = stroke(wobble([neck, [(neck[0] + hip[0]) / 2 + 0.8, (neck[1] + hip[1]) / 2], hip], seed * 3, 0.9), 1, pen);
  g += stroke(stepL.d, 1, pen) + stroke(stepR.d, 1, pen) + stroke(left.d, 1, pen);
  g += stroke(ring(head[0], head[1], 16, seed * 5, 1.1), 1, { ...pen, fill: CARD_BG });
  g += faceSvg(head, face, t);

  const [hx, hy] = right.end;
  if (prop === "lens") {
    g += stroke(ring(hx + 9, hy - 9, 8.5, seed, 0.7), 1, { color: INK, width: 1.8, fill: ex("#e7f5ff") });
    g += stroke(wobble([[hx - 1, hy + 1], [hx + 3, hy - 3]], seed, 0.4), 1, { color: INK, width: 2.6 });
  } else if (prop === "paper") {
    const x = (left.end[0] + hx) / 2 - 9;
    const y = hy - 19;
    const lines = [6, 11, 16].map((k, i) => stroke(wobble([[x + 5, y + k], [x + 18 - i * 3, y + k]], seed + i, 0.7), 1, { color: ex("#868e96"), width: 1.2 }));
    g += `<g transform="rotate(-9 ${x + 11} ${y + 11})">${stroke(roughPath(`M ${x} ${y} l 23 0 l 0 25 l -23 0 Z`, seed + 1, 0.7), 1, { color: INK, width: 1.4, fill: CARD_BG })}${lines.join("")}</g>`;
  } else if (prop === "pencil") {
    g += `<g transform="translate(${hx + Math.sin(t * 23) * 1.8} ${hy + Math.cos(t * 17) * 1.2}) rotate(38)">${PENCIL}</g>`;
  }
  g += stroke(right.d, 1, pen);
  if (prop === "note") g += stroke(roughPath(`M ${hx - 2} ${hy - 13} l 18 -2 l 1 17 l -18 2 Z`, seed + 1, 0.7), 1, { color: INK, width: 1.4, fill: ex("#fff9db") });
  return g;
}

function faceSvg(head: Pt, face: Face, t: number): string {
  const look = LOOK[face];
  const y = head[1] - 1 + (face === "down" ? 2.5 : 0);
  const blink = face !== "sad" && t % 3.3 > 3.18;
  const line = (d: string, w: number) => `<path d="${d}" stroke="${INK}" stroke-width="${w}" fill="none" stroke-linecap="round"/>`;
  const eye = (x: number) => {
    if (blink) return line(`M ${x - 2} ${y} l 4 0`, 1.6);
    if (face === "joy") return line(`M ${x - 2.6} ${y + 1} q 2.6 -4.4 5.2 0`, 1.7);
    if (face === "sad") return line(`M ${x - 2} ${y - 2} l 4 4 m 0 -4 l -4 4`, 1.5);
    return `<circle cx="${x}" cy="${y}" r="1.8" fill="${INK}"/>`;
  };
  const mx = head[0] + look * 0.8;
  const my = head[1] + 6.5;
  const mouth =
    face === "joy"
      ? `M ${mx - 5} ${my - 1} q 5 6.5 10 0`
      : face === "sad"
        ? `M ${mx - 4} ${my + 2.5} q 4 -4.5 8 0`
        : face === "o"
          ? `M ${mx - 1.8} ${my} a 1.8 2.2 0 1 0 3.6 0 a 1.8 2.2 0 1 0 -3.6 0`
          : `M ${mx - 3} ${my} q 3 1.8 6 0`;
  return eye(head[0] + look - 4.6) + eye(head[0] + look + 4.6) + line(mouth, 1.6);
}

/** 走得多快（像素 / 秒）→ 步子的幅度。 */
export const gait = (speed: number) => clamp(speed / 150);
