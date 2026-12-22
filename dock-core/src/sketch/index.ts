// 共用的手绘引擎：人物、物件、特效。纯计算、无 DOM —— 画布（MCP App）、GUI 的 Spatial 都用这一套。

export * from "./ink.ts";
export { drawFace, faceOf, emoteOf, isMood, mixFace, MOOD_NAMES, heart, star, drop, type Face, type Mood } from "./face.ts";
export { POSES, isPose, mixPosed, poseNote, posed, walking, type PoseName, type Posed, type Rig, type HandShape } from "./pose.ts";
export { ROLE_NAMES, isRole, lookOf, roleNote, type Look, type Role } from "./roles.ts";
export { blinkAt, chatter, drawActor, type ActorOut, type Anchors } from "./actor.ts";
export * from "./props.ts";
export * from "./fx.ts";
export { actorAt, ACTOR_H, ACTOR_W, moodForPose, poseForMood, propForPose, type CastState } from "./cast.ts";
export { ACTIVITY_KINDS, activityNote, isActivity, Performer, type Activity, type ActivityKind, type Beat } from "./acting.ts";
export * from "./backdrop.ts";
export { catalog } from "./catalog.ts";
