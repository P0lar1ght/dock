// 表演：只说「此刻在干什么」，这里负责演——同一件事干久了会换姿势（想着想着挠头，命令跑久了坐下喝茶、
// 打起瞌睡），事情接连变时不抽搐，说的话是喜是忧脸上看得出来。
//
// 画布板边的小搭档、Spatial 1D 舞台、2D 会话节点都用这一份，三处看到的是同一个人在干同一件事。
// 纯计算：时间都由调用方给（秒），没有时钟、没有 DOM。

import type { CastState } from "./cast.ts";
import type { Mood } from "./face.ts";
import type { PoseName } from "./pose.ts";
import type { PropKind } from "./props.ts";

/** 一拍：摆什么姿势、什么表情、手里拿什么，演多少秒（最后一拍可以不写，一直演）。 */
export interface Beat {
  pose: PoseName;
  mood: Mood;
  s?: number;
  hold?: PropKind | null;
  /** 头顶冒什么；不写 = 跟着情绪，"" = 什么都不冒。 */
  emote?: string;
  /** 看哪（−1–1，画面方向）。 */
  gaze?: readonly [number, number];
}

interface Act {
  beats: readonly Beat[];
  /** 演完一遍从第几拍接着演；不写 = 停在最后一拍。 */
  loop?: number;
  note: string;
}

const up = [0.5, -0.8] as const;
const side = [1, 0.1] as const;
const down = [0.6, 0.7] as const;

const ACTS = {
  idle: { note: "nothing to do", beats: [{ pose: "stand", mood: "calm" }] },
  rest: { note: "nothing to do for hours", beats: [{ pose: "sip", mood: "calm" }] },
  nap: { note: "nothing to do for days", beats: [{ pose: "sleep", mood: "sleepy" }] },
  greet: { note: "someone walked up", beats: [{ pose: "wave", mood: "happy", s: 1.7 }, { pose: "stand", mood: "happy" }] },
  held: { note: "picked up and dangling", beats: [{ pose: "float", mood: "surprised", s: 1 }, { pose: "float", mood: "silly", emote: "" }] },
  listen: { note: "just been told something", beats: [{ pose: "stand", mood: "curious", emote: "", s: 1.2 }, { pose: "think", mood: "thinking" }] },
  think: {
    note: "thinking it through",
    beats: [
      { pose: "think", mood: "thinking", gaze: up, s: 5 },
      { pose: "scratch", mood: "confused", emote: "", gaze: up, s: 2.6 },
      { pose: "think", mood: "thinking", gaze: down, s: 4.4 },
      { pose: "cross", mood: "thinking", gaze: side, s: 3.6 },
    ],
    loop: 0,
  },
  write: {
    note: "writing or editing something",
    beats: [
      { pose: "type", mood: "determined", emote: "", s: 6 },
      { pose: "type", mood: "happy", emote: "", s: 3.5 },
      { pose: "think", mood: "thinking", emote: "", gaze: side, s: 1.8 },
      { pose: "type", mood: "calm", emote: "", s: 6 },
    ],
    loop: 0,
  },
  read: {
    note: "reading",
    beats: [
      { pose: "read", mood: "calm", s: 4.5 },
      { pose: "read", mood: "curious", emote: "", s: 3 },
      { pose: "read", mood: "thinking", emote: "", s: 3 },
    ],
    loop: 0,
  },
  search: {
    note: "looking for something",
    beats: [
      { pose: "search", mood: "curious", emote: "", s: 4.2 },
      { pose: "look", mood: "curious", emote: "", s: 2.6 },
    ],
    loop: 0,
  },
  browse: {
    note: "on the web",
    beats: [
      { pose: "read", mood: "curious", hold: "tablet", emote: "", s: 4 },
      { pose: "read", mood: "surprised", hold: "tablet", emote: "", s: 1.8 },
      { pose: "read", mood: "thinking", hold: "tablet", emote: "", s: 4 },
    ],
    loop: 0,
  },
  run: {
    note: "running a command, then waiting for it",
    beats: [
      { pose: "type", mood: "determined", emote: "", s: 2.4 },
      { pose: "cross", mood: "calm", gaze: side, s: 5 },
      { pose: "look", mood: "curious", emote: "", s: 3 },
      { pose: "hips", mood: "calm", gaze: side, s: 5 },
      { pose: "sip", mood: "calm", gaze: side, s: 26 },
      { pose: "sleep", mood: "sleepy" },
    ],
  },
  draw: {
    note: "drawing",
    beats: [
      { pose: "write", mood: "happy", s: 5 },
      { pose: "hips", mood: "proud", emote: "", gaze: side, s: 1.6 },
      { pose: "write", mood: "determined", emote: "", s: 5 },
    ],
    loop: 0,
  },
  plan: {
    note: "ticking off a list",
    beats: [
      { pose: "read", mood: "determined", hold: "clipboard", s: 4 },
      { pose: "think", mood: "thinking", emote: "", gaze: up, s: 2 },
    ],
    loop: 0,
  },
  recall: {
    note: "looking something up in memory",
    beats: [
      { pose: "scratch", mood: "thinking", gaze: up, s: 1.6 },
      { pose: "read", mood: "calm", hold: "notebook", s: 4 },
    ],
    loop: 0,
  },
  delegate: {
    note: "sent someone off to do it",
    beats: [
      { pose: "point", mood: "determined", s: 1.8 },
      { pose: "wave", mood: "happy", s: 2.2 },
      { pose: "hips", mood: "calm", gaze: side, s: 6 },
      { pose: "look", mood: "curious", emote: "", s: 3 },
      { pose: "cross", mood: "calm", gaze: side, s: 7 },
    ],
    loop: 2,
  },
  talk: {
    note: "explaining",
    beats: [
      { pose: "talk", mood: "happy", emote: "", s: 4 },
      { pose: "present", mood: "happy", emote: "", s: 2.8 },
      { pose: "explain", mood: "happy", emote: "", s: 3 },
      { pose: "talk", mood: "calm", emote: "", s: 3.6 },
      { pose: "point", mood: "happy", emote: "", s: 2.4 },
    ],
    loop: 0,
  },
  wait: {
    note: "needs the user",
    beats: [
      { pose: "wave", mood: "curious", emote: "?", s: 3.4 },
      { pose: "beg", mood: "worried", emote: "?", s: 3 },
      { pose: "hips", mood: "curious", emote: "?", s: 6 },
      { pose: "wave", mood: "curious", emote: "?", s: 2.4 },
      { pose: "sit", mood: "curious", hold: null, emote: "?", s: 14 },
    ],
    loop: 2,
  },
  got: { note: "found it / that worked", beats: [{ pose: "idea", mood: "happy", emote: "bulb", s: 1.3 }, { pose: "think", mood: "thinking" }] },
  oops: {
    note: "that step failed",
    beats: [
      { pose: "startle", mood: "surprised", s: 0.6 },
      { pose: "facepalm", mood: "worried", s: 2 },
      { pose: "scratch", mood: "confused", s: 2.4 },
      { pose: "think", mood: "determined", s: 5 },
    ],
  },
  done: {
    note: "all done",
    beats: [
      { pose: "cheer", mood: "joy", s: 1.9 },
      { pose: "thumbs", mood: "wink", emote: "sparkle", s: 2.4 },
      { pose: "hips", mood: "proud", emote: "", s: 4 },
      { pose: "stand", mood: "happy", emote: "" },
    ],
  },
  error: {
    note: "the whole thing failed",
    beats: [
      { pose: "startle", mood: "shocked", s: 0.7 },
      { pose: "facepalm", mood: "sad", emote: "", s: 2.2 },
      { pose: "kneel", mood: "sad", s: 6 },
      { pose: "tired", mood: "sad", emote: "" },
    ],
  },
} as const satisfies Record<string, Act>;

export type ActivityKind = keyof typeof ACTS;
export const ACTIVITY_KINDS = Object.keys(ACTS) as ActivityKind[];
export const isActivity = (k: string): k is ActivityKind => k in ACTS;
export const activityNote = (k: ActivityKind): string => ACTS[k].note;

/** 此刻在干什么；`text` 是一小句（正在想的话、正在说的话、正在跑的命令）。 */
export interface Activity {
  kind: ActivityKind;
  text?: string;
}

// ---- 话里的情绪 ----

const TONES: readonly [RegExp, readonly Beat[]][] = [
  [/抱歉|对不起|很遗憾|没能|没成|做不到|失败|报错|出错|挂了|\b(sorry|failed|unable|cannot|can't|error)\b/i, [{ pose: "beg", mood: "worried", s: 2.6 }, { pose: "talk", mood: "worried", emote: "" }]],
  [/注意|小心|警告|危险|千万|务必|别忘|\b(careful|warning|beware|never|danger)/i, [{ pose: "stop", mood: "determined", s: 2.4 }, { pose: "point", mood: "determined" }]],
  [/搞定|修好|完成了|都过了|通过了|成功|没问题|太好了|好消息|\b(fixed|passed|works|done|success|great)\b|🎉|✅/i, [{ pose: "explain", mood: "joy", s: 2.6 }, { pose: "talk", mood: "happy", emote: "" }]],
  [/原来|没想到|竟然|居然|奇怪|有意思|关键是|\b(turns out|surprising|interesting|aha)\b/i, [{ pose: "idea", mood: "surprised", emote: "bulb", s: 2.4 }, { pose: "talk", mood: "happy", emote: "" }]],
  [/[?？]\s*$|不确定|不清楚|拿不准|\bnot sure\b/i, [{ pose: "shrug", mood: "confused", s: 2.4 }, { pose: "talk", mood: "curious", emote: "" }]],
  [/首先|第一|接下来|然后|下一步|我先|我来|\b(first|next|then|let me)\b/i, [{ pose: "point", mood: "determined", emote: "", s: 2.4 }, { pose: "talk", mood: "happy", emote: "" }]],
];
/** 说这句话时怎么演；听不出情绪回 null（就平常地讲）。 */
const toneOf = (text: string): number => TONES.findIndex(([re]) => re.test(text));

// ---- 演员 ----

/** 一件事至少演这么久再换下一件：一口气跑一串小工具时不抽搐。要你处理、出错、干完立刻演。 */
const DWELL = 0.5;
/** 一种语气至少讲这么久。 */
const TONE_DWELL = 1.8;
const URGENT = new Set<ActivityKind>(["wait", "error", "done", "oops"]);
/** 没地方摆桌子时，打字换成站着写。 */
const STANDING: Partial<Record<PoseName, PoseName>> = { type: "write" };

type Acting = Pick<CastState, "pose" | "mood" | "since" | "fromPose" | "fromMood" | "hold" | "emote" | "gaze">;

/**
 * 一个人的表演。告诉他在干什么（`set`），每帧问他此刻什么样子（`at`）。
 * `desk: false` = 旁边没地方摆桌子（走廊里的小孩、窄处的人）。
 */
export class Performer {
  private act: Activity = { kind: "idle" };
  private tone = -1;
  private since = -99;
  private toneSince = -99;
  private next: Activity | null = null;
  /** 上一件事最后摆的样子：从它过渡过来。 */
  private left: Beat = ACTS.idle.beats[0];
  private readonly desk: boolean;

  constructor(opt: { desk?: boolean } = {}) {
    this.desk = opt.desk ?? true;
  }

  get kind(): ActivityKind {
    return (this.next ?? this.act).kind;
  }
  get text(): string {
    return (this.next ?? this.act).text ?? "";
  }

  /** 换一件事。给了 `ago`（秒）= 他早就在干了（刚出现、历史里的）：直接是那时候的样子，不从上一个样子过渡。 */
  set(a: Activity, now: number, ago?: number): void {
    if (ago !== undefined) {
      this.act = a;
      this.next = null;
      this.tone = -1;
      this.since = this.toneSince = now - ago;
      this.left = this.beat(now).beat;
      return;
    }
    if (a.kind === this.act.kind) {
      this.next = null;
      this.act = a;
      this.retone(now);
      return;
    }
    this.next = a;
    if (URGENT.has(a.kind)) this.turn(now);
    else this.settle(now);
  }

  /** 从头再演一遍（又过来打招呼）：和现在的一样也重来。 */
  again(a: Activity, now: number): void {
    this.next = a;
    this.turn(now);
  }

  private settle(now: number): void {
    if (this.next && now - this.since >= DWELL) this.turn(now);
  }
  private turn(now: number): void {
    if (!this.next) return;
    this.left = this.beat(now).beat;
    this.act = this.next;
    this.next = null;
    this.since = now;
    this.tone = this.act.kind === "talk" ? toneOf(this.act.text ?? "") : -1;
    this.toneSince = now;
  }
  private retone(now: number): void {
    if (this.act.kind !== "talk" || now - this.toneSince < TONE_DWELL) return;
    const tone = toneOf(this.act.text ?? "");
    // 听不出情绪的一句：接着上一句的样子讲，不急着换。
    if (tone < 0 || tone === this.tone) return;
    this.left = this.beat(now).beat;
    this.tone = tone;
    this.toneSince = now;
  }

  /** 现在这一拍、演了多久、上一拍。 */
  private beat(now: number): { beat: Beat; into: number; prev: Beat; last: boolean } {
    const act: Act = ACTS[this.act.kind];
    const tone = this.tone >= 0 ? TONES[this.tone][1] : null;
    const spent = (b: readonly Beat[]) => b.reduce((n, x) => n + (x.s ?? 0), 0);
    // 有情绪的一句演完接着平常地讲。
    const beats = tone ? [...tone.map((b) => ({ ...b, s: b.s ?? 4 })), ...act.beats] : act.beats;
    const loop = act.loop === undefined ? undefined : act.loop + (tone?.length ?? 0);
    let at = Math.max(0, now - (tone ? this.toneSince : this.since));
    let i = 0;
    let prev = this.left;
    const round = loop === undefined ? 0 : spent(beats.slice(loop));
    const first = spent(beats);
    if (round > 0 && at >= first) {
      at = (at - first) % round;
      i = loop!;
      prev = beats[beats.length - 1];
    }
    while (i < beats.length - 1 && at >= (beats[i].s ?? Infinity)) {
      at -= beats[i].s!;
      prev = beats[i];
      i++;
    }
    return { beat: beats[i], into: at, prev, last: loop === undefined && i === beats.length - 1 };
  }

  at(now: number): Acting {
    this.settle(now);
    const { beat, into, prev } = this.beat(now);
    const pose = (p: PoseName): PoseName => (this.desk ? p : (STANDING[p] ?? p));
    const same = pose(prev.pose) === pose(beat.pose);
    return {
      pose: pose(beat.pose),
      mood: beat.mood,
      // 同一个姿势只换了表情：姿势接着演，不从头来一遍。
      since: into,
      // 换完了就不用再报从哪来。
      ...(same || into > 1 ? {} : { fromPose: pose(prev.pose) }),
      ...(into > 1 ? {} : { fromMood: prev.mood }),
      ...(beat.hold !== undefined ? { hold: beat.hold } : {}),
      ...(beat.emote !== undefined ? { emote: beat.emote } : {}),
      ...(beat.gaze ? { gaze: beat.gaze } : {}),
    };
  }

  /** 演完了、停在最后一拍，也换完姿势了：可以不再画（站着、坐着、睡着、垂头丧气）。 */
  resting(now: number): boolean {
    if (this.next) return false;
    const { into, last } = this.beat(now);
    return last && into > 1;
  }
}
