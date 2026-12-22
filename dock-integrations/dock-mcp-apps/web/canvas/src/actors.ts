// 画板上的人和物件 → 手绘引擎的输入。静止的那份（SVG 图片，编辑器里显示、导出用）和活的那份都从这里出。

import {
  ACTOR_H, ACTOR_W, Pen, backdropDark, backdropDye, drawBackdrop, isBackdrop, actorAt, boil, drawProp, isMood, isPose, isProp, isRole, lookOf, poseForMood, propSize, propState, svgDoc, hash,
  type CastState, type Look, type Mark, type Mood, type PoseName, type PropKind, type Pt,
} from "dock-core/sketch";
import { feel } from "./feel.ts";
import { settled, type ActorLive, type ActorSpec, type PropSpec } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
const mood = (m: unknown): Mood | undefined => (typeof m === "string" && isMood(m) ? m : undefined);
const pose = (p: unknown): PoseName | undefined => (typeof p === "string" && isPose(p) ? p : undefined);

export interface ActorScene {
  /** 看哪（−1–1）。 */
  gaze?: Pt;
  aim?: number;
  /** 正在说的这句话：没指定神态时按它来。 */
  text?: string;
  still?: boolean;
  /** 一直循环着看（平时看板）：挥手这类隔一阵再来一次。 */
  loop?: boolean;
}

/** 这个人此刻的样子。 */
export function castOf(id: string, spec: ActorSpec, live: ActorLive | undefined, s: ActorScene): CastState {
  const role = isRole(spec.role) ? spec.role : "man";
  const since = live?.since ?? 9;
  const m = mood(spec.mood);
  const own = pose(settled(spec.pose, since, s.loop));
  // 说话时：姿势、情绪没指定的，按这句话来。
  const said = s.text && live?.line !== null && live?.line !== undefined ? feel(s.text, live.line) : null;
  const rest: PoseName = m && !spec.pose ? poseForMood(m) : "stand";
  const now = own && own !== "stand" ? own : (said?.pose ?? own ?? rest);
  const state: CastState = {
    role, look: spec.look as Partial<Look> | undefined, id: hash(id) % 97,
    pose: now, mood: m ?? (said && (!spec.pose || spec.pose === "stand") ? said.mood : undefined),
    since, gaze: s.gaze, aim: s.aim, talk: live?.talk, still: s.still,
    flip: spec.flip ?? (live ? live.dir < 0 : false),
  };
  if (spec.hold === null || spec.hold === "none") state.hold = null;
  else if (spec.hold && isProp(spec.hold)) state.hold = spec.hold;
  if (spec.holdText) state.holdText = spec.holdText;
  if (spec.emote !== undefined) state.emote = spec.emote === "none" ? "" : spec.emote;
  else if (spec.pose && !m && !said) state.emote = undefined;
  if (live?.from) {
    state.fromPose = pose(live.from.pose) ?? (mood(live.from.mood) && !live.from.pose ? poseForMood(mood(live.from.mood)!) : "stand");
    state.fromMood = mood(live.from.mood);
  }
  if (live?.walk && live.walk.amount > 0) {
    const how = live.walk.how;
    if (how === "run" || how === "sneak" || how === "fly" || how === "jump" || how === "climb") state.pose = how;
    else if (how === "walk") {
      if (state.pose !== "carry" && state.pose !== "push" && state.pose !== "phone" && state.pose !== "tired") state.pose = "stand";
      state.walk = live.walk;
    } else if (how === "slide") state.pose = own ?? "stand";
    state.since = 9;
    delete state.fromPose;
  }
  return state;
}

export const actorMarks = (s: CastState, t: number) => actorAt(s, t);

/** 这个人 1 倍时脚底到头顶占的框（画板元素的尺寸就是它乘大小）。 */
export const actorBox = (spec: ActorSpec) => {
  const size = isRole(spec.role) ? lookOf(spec.role, spec.look as Partial<Look> | undefined).size : 1;
  return { w: ACTOR_W * size, h: ACTOR_H * size, size };
};

export interface PropLive { t: number; gaze?: Pt; talk?: number; still?: boolean; level?: number }
export function propMarks(id: string, spec: PropSpec, l: PropLive): Mark[] {
  const kind: PropKind = isProp(spec.kind) ? spec.kind : "package";
  const seed = 1 + (hash(id) % 13) + boil(l.t + (hash(id) % 7) * 0.11, l.still) * 17;
  const p = new Pen(seed, 3, 0.85);
  drawProp(p, { kind, t: l.t, ...propState(kind, spec.state, l.level ?? spec.level), color: spec.color, text: spec.text, mood: mood(spec.mood), gaze: l.gaze, talk: l.talk, seed, still: l.still });
  return p.marks;
}

const PAD = 0.18;
/** 静止的样子 → SVG 图片（四周留边：头顶的记号、伸出去的手不被裁掉）。画板元素的框按同样的比例放大。 */
export function actorSvg(id: string, spec: ActorSpec): string {
  const { w, h } = actorBox(spec);
  const state = castOf(id, spec, undefined, { still: true });
  state.since = 1.1;
  const { marks } = actorAt(state, 1.1);
  return svgDoc(marks, { x: -w * (0.5 + PAD), y: -h * (1 + PAD * 0.6), w: w * (1 + 2 * PAD), h: h * (1 + PAD * 0.6 + 0.03) }, { scale: 3 });
}
export function propSvg(id: string, spec: PropSpec): string {
  const kind: PropKind = isProp(spec.kind) ? spec.kind : "package";
  const { w, h } = propSize(kind);
  return svgDoc(propMarks(id, spec, { t: 0.4, still: true }), { x: -w / 2, y: -h, w, h: h * 1.03 }, { scale: 3 });
}
export const backdropMarks = (kind: string, t: number, placed?: ReadonlySet<string>): Mark[] => (isBackdrop(kind) ? drawBackdrop(kind, t, placed) : []);
/** 这张布景的光里，没写颜色的物件该是什么色（夕阳是红的）。 */
export const dyeIn = (place: string | null, kind: string): string | undefined => (place && isBackdrop(place) ? backdropDye(place, kind) : undefined);
/** 这张布景的天是不是黑的（夜晚、太空）。 */
export const isNightPlace = (kind: string | null | undefined): boolean => !!kind && isBackdrop(kind) && backdropDark(kind);
export const backdropSvg = (kind: string): string => svgDoc(backdropMarks(kind, 2), { x: 0, y: 0, w: 1600, h: 900 });

/** SVG → data URL。复杂的布景有十几万字节：一次展开进参数里会撑爆调用栈，分段转。 */
export function svgUrl(svg: string): string {
  const bytes = new TextEncoder().encode(svg);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return `data:image/svg+xml;base64,${btoa(bin)}`;
}
