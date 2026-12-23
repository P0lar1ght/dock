// 名单：有哪些角色、姿势、情绪、物件、特效、动作，各是干什么的。画布的构建脚本把它写成 JSON 给 Rust 校验用。

import { MOOD_NAMES } from "./face.ts";
import { EMOTE_NAMES, FX_NAMES, MOTION_NAMES, fxNote, fxSeconds, motionLoops, motionNote, motionSeconds } from "./fx.ts";
import { POSES, poseNote } from "./pose.ts";
import { PROP_NAMES, PROP_STATES, propNote, propSize } from "./props.ts";
import { ROLE_NAMES, lookOf, roleNote } from "./roles.ts";
import { ACTOR_H, ACTOR_W } from "./cast.ts";
import { BACKDROP_NAMES, backdropFloor, backdropNote } from "./backdrop.ts";

export function catalog() {
  return {
    actor: { w: ACTOR_W, h: ACTOR_H },
    roles: Object.fromEntries(ROLE_NAMES.map((r) => [r, { note: roleNote(r), size: lookOf(r).size, tool: lookOf(r).tool }])),
    poses: Object.fromEntries(POSES.map((p) => [p, poseNote(p)])),
    moods: MOOD_NAMES,
    emotes: EMOTE_NAMES,
    props: Object.fromEntries(PROP_NAMES.map((k) => [k, { ...propSize(k), note: propNote(k) }])),
    states: PROP_STATES,
    backdrops: Object.fromEntries(BACKDROP_NAMES.map((k) => [k, { note: backdropNote(k), floor: backdropFloor(k) }])),
    fx: Object.fromEntries(FX_NAMES.map((k) => [k, { note: fxNote(k), seconds: fxSeconds(k) }])),
    motions: Object.fromEntries(MOTION_NAMES.map((k) => [k, { note: motionNote(k), seconds: motionSeconds(k), loop: motionLoops(k) }])),
  };
}
