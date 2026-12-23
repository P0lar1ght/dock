// 一个「角色此刻的样子」→ 笔画：把姿势、表情、装扮、手里的东西、头顶的记号凑到一起。
// 上一个样子还没换完时给 `from`，姿势和表情就平滑地过渡过去。

import { Pen, boil, clamp, mix, noise, smooth, type Mark, type Pt } from "./ink.ts";
import { drawActor, type Anchors } from "./actor.ts";
import { emoteOf, faceOf, mixFace, type Mood } from "./face.ts";
import { drawEmote, isEmote, type Emote } from "./fx.ts";
import { mixPosed, posed, walking, type PoseName, type Posed } from "./pose.ts";
import { drawHeld, drawProp, heldBoth, propState, type PropKind } from "./props.ts";
import { lookOf, type Look, type Role } from "./roles.ts";

/** 站着的人占多大（画板上那个元素的尺寸，1 倍）。 */
export const ACTOR_W = 130;
export const ACTOR_H = 220;

/** 姿势自带的情绪：没单说情绪时用它。 */
const POSE_MOOD: Partial<Record<PoseName, Mood>> = {
  think: "thinking", scratch: "confused", shrug: "confused", facepalm: "annoyed", panic: "scared", startle: "surprised", tired: "tired", stomp: "angry", idea: "happy", wave: "happy", stop: "determined",
  thumbs: "wink", beg: "worried", cheer: "joy", clap: "joy", dance: "joy", flex: "proud", hug: "love", cry: "crying", kneel: "sad", faint: "dizzy", sleep: "sleepy", push: "determined", pull: "determined",
  run: "determined", jump: "joy", fly: "determined", hammer: "determined", present: "happy", explain: "happy", talk: "happy", hips: "proud", search: "curious", look: "curious", climb: "determined", sneak: "smug", throw: "determined", carry: "calm",
};
export const moodForPose = (p: PoseName): Mood => POSE_MOOD[p] ?? "calm";
/** 只说了情绪、没说姿势时怎么站。 */
const MOOD_POSE: Partial<Record<Mood, PoseName>> = {
  joy: "cheer", proud: "hips", love: "hug", star: "clap", smug: "cross", curious: "look", thinking: "think", confused: "scratch", surprised: "startle", shocked: "panic", worried: "beg", scared: "panic", sad: "tired",
  crying: "cry", angry: "hips", furious: "stomp", annoyed: "cross", tired: "tired", sleepy: "sleep", dizzy: "stand", dead: "faint", determined: "hips", silly: "dance", shy: "stand",
};
export const poseForMood = (m: Mood): PoseName => MOOD_POSE[m] ?? "stand";
/** 有些姿势空着手很怪：默认塞个东西。 */
const POSE_PROP: Partial<Record<PoseName, PropKind>> = { read: "open-book", sip: "coffee", phone: "phone", search: "magnifier", write: "marker", carry: "package", hammer: "hammer" };
/** 近侧的手另有用处的姿势：手里的东西换到另一只手。 */
const BUSY = new Set<PoseName>(["wave", "scratch", "facepalm", "salute", "stop", "look", "think", "thumbs", "point", "whisper"]);
export const propForPose = (p: PoseName): PropKind | undefined => POSE_PROP[p];

export interface CastState {
  role: Role;
  look?: Partial<Look>;
  pose: PoseName;
  mood?: Mood;
  /** 摆这个姿势多久了（秒）；上一个姿势 / 情绪，过渡用。 */
  since?: number;
  fromPose?: PoseName;
  fromMood?: Mood;
  /** 手里拿什么（null = 空手）。 */
  hold?: PropKind | null;
  holdText?: string;
  /** 看哪、指哪（−1–1，画面方向）。 */
  gaze?: Pt;
  aim?: number;
  talk?: number;
  flip?: boolean;
  /** 手 A 够到这里（脚底中点为原点、已含朝向和大小）：拿笔画画时手跟着笔尖。 */
  reach?: Pt;
  /** 走路：迈到哪了（弧度）、走得多起劲（0–1）。 */
  walk?: { phase: number; amount: number };
  /** 头顶冒什么：不给 = 跟着情绪；"" = 什么都不冒。 */
  emote?: string;
  still?: boolean;
  /** 不同的人错开眨眼、呼吸。 */
  id?: number;
}

/** 姿势换过去要多久。 */
const SWITCH = 0.32;

/** 某一刻的一个人：笔画 + 身上的几个点。`t` 秒。 */
export function actorAt(s: CastState, t: number): { marks: Mark[]; at: Anchors; behind: Mark[] } {
  const id = s.id ?? 0;
  const clock = t + id * 0.73;
  const since = s.since ?? 9;
  const k = smooth(since / SWITCH);
  const mood = s.mood ?? moodForPose(s.pose);
  const now: Posed = posed(s.pose, clock, since, s.aim);
  let body = s.fromPose && k < 1 ? mixPosed(posed(s.fromPose, clock, 9, s.aim), now, k) : now;
  if (s.walk) body = walking(body, s.walk.phase, s.walk.amount);
  if (s.reach) body = reaching(body, s.reach, (s.flip ? -1 : 1), lookOf(s.role, s.look).size);
  if (!s.still) body = lively(body, clock, s.talk ?? 0);
  const face = s.fromMood && k < 1 ? mixFace(faceOf(s.fromMood), faceOf(mood), k) : faceOf(mood);
  const look = lookOf(s.role, s.look);
  const hold = s.hold === null ? undefined : (s.hold ?? propForPose(s.pose));
  const both = !!hold && heldBoth(hold) && body.front;
  const seed = 1 + (id % 7) + boil(clock, s.still) * 11;
  const out = drawActor({
    look, posed: body, face, gaze: s.gaze, talk: s.talk, t: clock, flip: s.flip, seed, still: s.still, wink: mood === "wink",
    ...(hold ? { holdBoth: both, holdFar: BUSY.has(s.pose) && !s.reach, hold: (p: Pen, hand: "a" | "b" | "both") => drawHeld(p, { kind: hold, t: clock, ...propState(hold, undefined, undefined), text: s.holdText, seed }, hand) } : {}),
  });
  // 坐着、打字：凳子和桌子（不跟人一起晃）。
  const furniture = new Pen(seed, 3, 0.85);
  const front = new Pen(seed, 3, 0.85);
  const dir = s.flip ? -1 : 1;
  if (body.seat) {
    furniture.at(-12 * look.size * dir, 0, () => drawProp(furniture, { kind: "stool", t, level: 1, on: true, broken: false }), { sx: look.size });
    if (body.seat === "desk") front.at(60 * look.size * dir, 0, () => {
      front.at(0, 0, () => drawProp(front, { kind: "table", t, level: 1, on: true, broken: false }), { sx: 0.62, sy: 0.9 });
      front.at(4, -58, () => laptopSide(front, clock), {});
    }, { sx: look.size * dir, sy: look.size });
  }
  const marks = [...furniture.marks, ...out.marks, ...front.marks];
  const emote = s.emote ?? emoteOf(mood);
  if (emote && isEmote(emote) && k > 0.4) {
    const p = new Pen(seed + 3, 3, 0.8);
    const pop = mix(0.3, 1, smooth((since - SWITCH * 0.4) / 0.2));
    p.at(out.at.top[0], out.at.top[1] + 6, () => drawEmote(p, emote as Emote, clock), { sx: pop * mix(0.85, 1, look.size) });
    marks.push(...p.marks);
  }
  return { marks, at: out.at, behind: furniture.marks };
}

/** 活人不会定住：重心慢慢换、头轻轻歪；说话时跟着声音点头、起伏、手也带着动。 */
function lively(p: Posed, t: number, talk: number): Posed {
  const r = p.rig;
  const k = clamp(talk);
  const beat = noise(t * 2.6, 5);
  return {
    ...p,
    rig: {
      ...r,
      hipX: r.hipX + Math.sin(t * 0.9) * 1.6 + noise(t * 0.4, 11) * 1.4,
      tilt: r.tilt + noise(t * 0.5, 12) * 2.6 + beat * 5 * k,
      nod: r.nod + k * 2.6,
      lean: r.lean + noise(t * 0.45, 13) * 1.3 + noise(t * 1.7, 6) * 2.2 * k,
      sq: r.sq * (1 + Math.sin(t * 2.1) * 0.006 + (k - 0.4) * 0.02 * Math.min(1, k * 4)),
      ax: r.ax + noise(t * 2.1, 14) * 5 * k + noise(t * 0.6, 15) * 1.2,
      ay: r.ay - Math.max(0, beat) * 7 * k + Math.sin(t * 2.1) * 0.8,
      bx: r.bx + noise(t * 2.3, 16) * 5 * k + noise(t * 0.55, 17) * 1.2,
      by: r.by - Math.max(0, -beat) * 7 * k + Math.sin(t * 2.1) * 0.8,
    },
  };
}

/** 手 A 伸向一点：先把目标换到胸口坐标，够不着时人往那边倾一点。 */
function reaching(p: Posed, to: Pt, dir: number, size: number): Posed {
  const r = p.rig;
  const lean = r.lean;
  const chest: Pt = [r.hipX + r.x + Math.sin((lean / 180) * Math.PI) * 52, r.y - r.hip - 52];
  const [x, y] = [(to[0] * dir) / size - chest[0], to[1] / size - chest[1]];
  const far = Math.max(0, Math.hypot(x, y) - 52);
  const tip = clamp(far * 0.35 * Math.sign(x || 1), -14, 14);
  return { ...p, front: false, rig: { ...r, lean: lean + tip, ax: x, ay: y, ae: y < -20 ? -0.5 : 0.55 } };
}

/** 侧着的笔记本：屏幕背对观众的反面，键盘朝人。 */
function laptopSide(p: Pen, t: number): void {
  p.at(20, 0, () => p.poly([[0, 0], [6, 0], [24, -44], [18, -45]], { fill: "#ced4da" }));
  p.poly([[-24, 0], [24, 0], [25, -5], [-24, -5]], { fill: "#adb5bd" });
  p.poly([[17, -6], [35, -43], [-2, -30], [-12, -10]], { fill: "#d0ebff", ink: false, alpha: 0.42 + Math.sin(t * 9) * 0.07 });
}
