// 动画：片子放到第 `t` 秒时台上是什么样。同一个 `t` 永远画出同一张（能倒着拖）；
// 只有「停着等」的时候才看外面的钟（`Now.clock`、`Now.waited`）：东西还在抖，人换着花样等。

import { C, INK, actorAt, chatter, clamp, drawBubble, mix, movedBy, propSize, type CastState, type Mood, type PoseName, type PropKind, type Pt } from "dock-core/sketch";
import { lastLine } from "../../../dock/activity";
import type { Person } from "../figure";
import { CODE, boilSeed, ease, gait, grip, part, pop, wield, type Brush, type Path } from "./brush";
import { firstLine, plain, type Act, type Cls } from "./compile";
import { PEG_STEP, paperOf, type Place } from "./place";
import { isSeeking, type Reel, type Shot, type ShotKind, type WallClue } from "./reel";

/** 台外的事：跟播到哪无关，边跑边放时才有。 */
export interface Now {
  /** 一直在走的钟（秒）：呼吸、抖动。 */
  clock: number;
  /** 停住了多久（秒）：等它做完，或者放完了歇着。没停是 0。 */
  waited: number;
  /** 等你点头时他问的话。 */
  asking: string;
  /** 正在跑的命令：最近几行输出、测试跑到哪。 */
  output: { lines: string[]; pass: number; fail: number } | null;
  /** 派出去的、回来的是谁：和 2D、1D 里同一个人。 */
  kid: (ref: string) => Person;
  /** 截图；还没取到回 `null`。 */
  image: (of: NonNullable<Act["image"]>) => CanvasImageSource | null;
}

export const LOOKS: Record<Cls, { name: string; icon: PropKind; tone: string; tint: string }> = {
  look: { name: "看了", icon: "magnifier", tone: C.blueD, tint: "#e7f5ff" },
  edit: { name: "改了", icon: "pencil", tone: C.greenD, tint: "#ebfbee" },
  run: { name: "跑了", icon: "gear", tone: C.tealD, tint: "#e6fcf5" },
  branch: { name: "分支", icon: "signpost", tone: C.orangeD, tint: "#fff4e6" },
  commit: { name: "提交", icon: "package", tone: C.brownD, tint: "#fff4e6" },
  send: { name: "交出去", icon: "truck", tone: C.violetD, tint: "#f3f0ff" },
  web: { name: "上网", icon: "globe", tone: C.blueD, tint: "#e7f5ff" },
  desk: { name: "动桌面", icon: "monitor", tone: C.violetD, tint: "#f3f0ff" },
  plan: { name: "清单", icon: "clipboard", tone: C.orangeD, tint: "#fff9db" },
  memory: { name: "回想", icon: "notebook", tone: C.pinkD, tint: "#fff0f6" },
  ask: { name: "问你", icon: "letter", tone: C.orangeD, tint: "#fff9db" },
  kid: { name: "派人", icon: "letter", tone: C.violetD, tint: "#f3f0ff" },
  back: { name: "回来了", icon: "letter", tone: C.violetD, tint: "#f3f0ff" },
  wait: { name: "等结果", icon: "hourglass", tone: C.grayD, tint: "#f8f9fa" },
  draw: { name: "画板", icon: "pencil", tone: C.pinkD, tint: "#fff0f6" },
  tool: { name: "用工具", icon: "toolbox", tone: C.tealD, tint: "#e6fcf5" },
};
/** 图标缩到这么宽这么高的一格里。 */
function iconScale(kind: PropKind, w: number, h: number): number {
  const size = propSize(kind);
  return Math.min(w / size.w, h / size.h);
}

const LINE = 38;
const EDIT_LINE = 46;
const EDIT_SIZE = 21;
const EDIT_X = 40;
/** 编辑的纸上右边留给人站。 */
const EDIT_RIGHT = 170;
/** 命令跑出结果的时刻（镜头里的秒）。 */
const RESULT_AT = 1.7;
/** 机器屏幕上第一行字离机器顶多远；从那儿起放得下几行。 */
const SCREEN_ROWS = 180;
const screenRoom = (h: number, from: number): number => Math.floor((h - from - 92) / 34) + 1;

interface Posture {
  t: number;
  pose: PoseName;
  mood: Mood;
  hold?: PropKind | null;
  emote?: string;
  gaze?: Pt;
  flip?: boolean;
}
/** 等久了换着花样等。 */
const WAITING: Partial<Record<ShotKind, readonly (Omit<Posture, "t"> & { from: number })[]>> = {
  think: [
    { from: 0, pose: "think", mood: "thinking", gaze: [0.7, -0.6], emote: "dots" },
    { from: 7, pose: "scratch", mood: "confused", gaze: [0.6, -0.4] },
    { from: 11, pose: "cross", mood: "thinking", gaze: [0.7, -0.5], emote: "dots" },
    { from: 20, pose: "sip", mood: "thinking", hold: "coffee" },
    { from: 27, pose: "think", mood: "determined", gaze: [0.7, -0.6], emote: "dots" },
  ],
  run: [
    { from: 0, pose: "cross", mood: "calm", gaze: [1, -0.1] },
    { from: 6, pose: "look", mood: "curious", gaze: [1, -0.2] },
    { from: 11, pose: "cross", mood: "calm", gaze: [1, -0.1] },
    { from: 17, pose: "sip", mood: "calm", hold: "coffee" },
    { from: 40, pose: "sleep", mood: "sleepy" },
  ],
  kid: [
    { from: 0, pose: "wave", mood: "happy" },
    { from: 2.5, pose: "look", mood: "curious", gaze: [1, 0] },
    { from: 9, pose: "sip", mood: "calm", hold: "coffee" },
  ],
  wait: [{ from: 0, pose: "sip", mood: "calm", hold: "coffee" }],
};
WAITING.idle = WAITING.think;
/** 放完了：站一会儿，坐下喝口咖啡。 */
const RESTING = [
  { from: 0, pose: "stand", mood: "happy" },
  { from: 9, pose: "sip", mood: "calm", hold: "coffee" },
] as const;

const ASKS = /[?？]|是否|吗/;
const SETTLED = /所以|原来|就是|确认|成立|通过|完整|说明/;
const CHINESE = /[\u4e00-\u9fff]/;

export class Scene {
  private place: Place;
  private person: Person;
  private path: Path = [];
  private acts: Posture[] = [];
  /** 小人画多大；他够得着的高度都按它算。 */
  private K = 1.35;
  /** 模型正在写的那一行往哪走：笔跟过去，不瞬移。 */
  private nib: { key: string; at: Pt } | null = null;

  constructor(place: Place, person: Person) {
    this.place = place;
    this.person = person;
  }

  /** 台面、片子变了：重排人走的路。 */
  stage(place: Place, person: Person, reel: Reel): void {
    this.place = place;
    this.person = person;
    this.K = place.tall ? 1.15 : 1.35 * clamp(place.sheet.h / 482, 0.85, 1.25);
    const { sheet: S, home } = place;
    const path: Path = [[0, home]];
    const acts: Posture[] = [{ t: -9, pose: "stand", mood: "calm", emote: "" }];
    const here = () => path[path.length - 1][1];
    const go = (t: number, x: number) => {
      if (t - path[path.length - 1][0] > 0.02) path.push([t, x]);
    };
    const stay = (t: number) => go(t, here());
    const back = (t: number) => {
      stay(t);
      if (here() !== home) go(t + 0.5, home);
    };
    const pose = (t: number, name: PoseName, mood: Mood, o: Partial<Posture> = {}) => acts.push({ t, pose: name, mood, emote: "", hold: null, ...o });
    for (const s of reel.shots) {
      const { t0, t1, act: a } = s;
      const d = t1 - t0;
      switch (s.kind) {
        case "note":
          back(t0);
          pose(t0 + 0.2, "look", "curious", { gaze: [0.8, 0.4] });
          pose(t0 + 0.95, "read", "curious", { hold: "letter" });
          pose(t1 - 0.5, "salute", "determined");
          break;
        case "think": {
          back(t0);
          pose(t0, "think", "thinking", { gaze: [0.7, -0.6] });
          const said = s.think.join("");
          if (d > 2.2) pose(t0 + d * 0.5, ASKS.test(said) ? "scratch" : "cross", ASKS.test(said) ? "confused" : "thinking", { gaze: [0.7, -0.4] });
          if (!s.open && SETTLED.test(said)) pose(t1 - 0.6, "idea", "happy", { emote: "bulb" });
          break;
        }
        case "idle":
          back(t0);
          pose(t0, "think", "thinking", { gaze: [0.7, -0.6] });
          break;
        case "say":
          back(t0);
          pose(t0, ASKS.test(firstLine(s.text)) ? "shrug" : "explain", "happy", { gaze: [0.6, -0.2] });
          if (d > 1.8) pose(t0 + d * 0.5, "present", "happy");
          break;
        case "tell":
          back(t0);
          pose(t0, "present", "happy");
          for (let t = t0 + 2.2, i = 0; t < t1 - 1; t += 2.2, i++) pose(t, (["explain", "point", "present"] as const)[i % 3], "happy");
          if (!s.open) {
            pose(t1 - 0.9, "thumbs", "proud", { emote: "sparkle" });
            pose(t1 - 0.02, "stand", "happy");
          }
          break;
        case "end":
          back(t0);
          pose(t0, s.ok ? "stand" : "facepalm", s.ok ? "calm" : "worried", { emote: s.ok ? "" : "sweat" });
          pose(t0 + 1.4, s.ok ? "stand" : "tired", s.ok ? "calm" : "sad");
          break;
        case "edit": {
          const p = this.writing(s);
          stay(t0);
          go(t0 + 0.5, S.x + S.w * 0.5);
          stay(p.done);
          go(p.done + 0.45, S.x + S.w - 150);
          pose(t0, "write", "determined", { flip: true, gaze: [-0.9, -0.3] });
          pose(p.done, a!.ok ? "hips" : "facepalm", a!.ok ? "proud" : "worried", { flip: true, emote: a!.ok ? "" : "sweat" });
          break;
        }
        case "run": {
          const m = this.machineBox();
          stay(t0);
          go(t0 + 0.5, m.x - m.w / 2 - 140);
          pose(t0, "carry", "determined", { hold: "document" });
          pose(t0 + 0.5, "push", "determined");
          pose(t0 + 0.95, "cross", "calm", { gaze: [1, -0.1] });
          if (s.open) break;
          if (a!.ok) pose(t0 + RESULT_AT, a!.tests ? "cheer" : "thumbs", "joy");
          else {
            pose(t0 + RESULT_AT, "startle", "shocked", { emote: "!" });
            pose(t0 + RESULT_AT + 0.7, "facepalm", "worried", { emote: "sweat" });
            pose(t1 - 0.6, "idea", "determined", { emote: "bulb" });
          }
          break;
        }
        case "branch":
          stay(t0);
          go(t0 + 0.45, S.x + S.w / 2 - 270);
          pose(t0 + 0.3, "hammer", "determined", { hold: "hammer" });
          pose(t1 - 0.5, "hips", "proud");
          break;
        case "commit":
          stay(t0);
          go(t0 + 0.45, S.x + S.w / 2 - 250);
          pose(t0 + 0.2, "push", "determined");
          pose(t0 + d * 0.62, a!.ok ? "thumbs" : "facepalm", a!.ok ? "wink" : "worried", { emote: a!.ok ? "sparkle" : "sweat" });
          break;
        case "send":
          stay(t0);
          go(t0 + 0.4, S.x + S.w / 2 - 390);
          pose(t0 + 0.1, "push", "determined");
          pose(t0 + d * 0.4, "wave", a!.ok ? "happy" : "worried", { emote: a!.ok ? "" : "sweat" });
          break;
        case "ask":
          stay(t0);
          go(t0 + 0.4, S.x - 110);
          pose(t0, "wave", "curious", { emote: "?" });
          break;
        case "kid":
          stay(t0);
          go(t0 + 0.4, S.x - 110);
          pose(t0, "point", "determined", { gaze: [0.9, 0] });
          pose(t0 + 1, "wave", "happy");
          if (!s.open && !a!.away) pose(t1 - 1.5, s.ok ? "clap" : "shrug", s.ok ? "joy" : "confused");
          break;
        case "back":
          stay(t0);
          go(t0 + 0.4, S.x - 110);
          pose(t0, "wave", "happy");
          pose(t0 + 1.1, "read", "curious", { hold: "document" });
          break;
        case "memory":
          back(t0);
          pose(t0, "read", "curious", { hold: "open-book" });
          pose(t1 - 0.6, a!.ok && a!.rows.length ? "idea" : "shrug", a!.ok && a!.rows.length ? "happy" : "confused");
          break;
        case "wait":
          back(t0);
          pose(t0, "sip", "calm", { hold: "coffee" });
          break;
        case "flip":
          stay(t0);
          go(t0 + 0.4, S.x - 110);
          pose(t0, "look", "curious", { gaze: [0.9, -0.4] });
          break;
        default: {
          stay(t0);
          const rows = a!.rows;
          if (a!.scan && rows.some((r) => r.hot)) {
            go(t0 + 0.4, S.x + gutter(a!) + 50 - 108 * this.K);
            stay(t0 + d * 0.5);
            pose(t0, "search", "curious", { gaze: [0.6, -0.8] });
            pose(t1 - 0.4, "idea", "star", { emote: "!" });
            break;
          }
          go(t0 + 0.4, S.x - 102);
          pose(t0, "point", "curious", { gaze: [0.9, -0.5] });
          if (rows.some((r) => r.hot) && isSeeking(a!.cls)) pose(t0 + d * 0.62, "point", "surprised", { emote: "!", gaze: [0.9, -0.5] });
          if (!s.open && (!a!.ok || (isSeeking(a!.cls) && !rows.length && !a!.image))) pose(t0 + d * 0.62, "shrug", "confused", { emote: "?" });
        }
      }
    }
    stay(reel.end + 1);
    this.path = path;
    this.acts = acts;
  }

  // ---------------------------------------------------------------- 一张画面

  draw(b: Brush, reel: Reel, t: number, now: Now): void {
    const { W, floor } = this.place;
    const i = reel.indexAt(t);
    const s = reel.shots[i];
    if (!s) return;
    const failed = s.kind === "run" && !s.open && !s.ok ? s.t0 + RESULT_AT : Infinity;
    const jolt = t > failed && t < failed + 0.5 ? Math.sin(t * 70) * 7 * (1 - (t - failed) / 0.5) : 0;
    b.at(jolt, 0, () => {
      const ground: Pt[] = Array.from({ length: Math.ceil(W / 170) + 2 }, (_, n): Pt => [-80 + n * 170, floor + 4 + (n % 2) * 2]);
      b.pen(6, (p) => p.curve(ground, { ink: "#ced4da", w: 3 }));
      this.rope(b, reel, t, false);
      const before = this.lastStaged(reel, i);
      const wall = s.act ? [] : s.kind === "think" || s.kind === "say" || s.kind === "idle" ? reel.wallAt(s.t0) : [];
      if (s.act) {
        // 上一样东西让到一边。
        const gone = ease(t, s.t0, s.t0 + 0.22);
        const last = reel.shots[i - 1];
        if (gone < 1 && last?.act) b.at(-60 * gone, 0, () => this.prop(b, last.t1 - 0.001, last, now), { a: 1 - gone });
        this.prop(b, t, s, now);
      } else if (wall.length) this.wall(b, t, s, wall, before);
      else if (before && (s.kind === "think" || s.kind === "say" || s.kind === "idle")) this.faded(b, before, now);
      if (s.kind === "tell" || s.kind === "end") this.paper(b, t, s);
      this.actor(b, t, s, now);
      this.rope(b, reel, t, true);
      if (s.kind === "note") this.note(b, t, s);
      if (s.kind === "think" && (s.open ? s.text : s.think.length)) this.thought(b, t, s, now, i <= 1 || (!wall.length && !before));
    });
  }

  /** 想事情的时候，刚才那样东西淡淡地留在台上。 */
  private faded(b: Brush, s: Shot, now: Now): void {
    b.at(0, 0, () => this.prop(b, s.t1 - 0.001, s, now), { a: 0.4 });
  }
  private lastStaged(reel: Reel, i: number): Shot | null {
    for (let k = i - 1; k >= 0 && k >= i - 3; k--) {
      const s = reel.shots[k];
      if (s.act) return s;
      if (s.kind === "note" || s.kind === "tell") return null;
    }
    return null;
  }

  // ---------------------------------------------------------------- 绳子

  /** 挂好了的在东西后面，正飞过去的（`flying`）在前面。 */
  private rope(b: Brush, reel: Reel, t: number, flying: boolean): void {
    const { W, rope: y, pegs: room } = this.place;
    const span = Math.ceil(W / 12);
    if (!flying) b.pen(2, (p) => p.curve(Array.from({ length: 13 }, (_, i): Pt => [i * span, y + 10 * Math.sin((i / 12) * Math.PI)]), { ink: "#ced4da", w: 3 }));
    const { pegs } = reel;
    const n = pegs.filter((c) => t >= c.t).length;
    const scroll = pegs.reduce((k, c, i) => k + (i >= room ? ease(t, c.t, c.t + 0.5) : 0), 0);
    pegs.forEach((c, i) => {
      if (t < c.t || i < n - room - 1) return;
      const look = LOOKS[c.cls];
      const fly = ease(t, c.t, c.t + 0.6);
      if (fly < 1 !== flying) return;
      const at = 108 + (i - scroll) * PEG_STEP;
      const swing = t - c.t - 0.6;
      const bump = c.bumps.filter((x) => t >= x.t).pop() ?? c.bumps[0];
      const hop = movedBy("pop", (t - bump.t) / 0.5, t);
      const from: Pt = [this.place.sheet.x + this.place.sheet.w * 0.6, this.place.sheet.y + this.place.sheet.h * 0.58];
      const x = fly < 1 ? mix(from[0], at, fly) : at;
      const yy = (fly < 1 ? mix(from[1], y + 8, fly) - Math.sin(fly * Math.PI) * 50 : y + 8);
      const tone = c.bad ? C.redD : look.tone;
      b.at(
        x,
        yy,
        () => {
          b.pen(3 + i, (p) => {
            p.rect(-80, 0, 160, 62, 7, { fill: c.bad ? "#fff5f5" : look.tint, ink: tone, w: 2.3 });
            p.rect(-6, -15, 12, 23, 3, { fill: "#eac29a", w: 2 });
          }, 1, 2.3, 0.7);
          b.at(-56, 53, () => b.prop(look.icon, 1, { seed: 4 }), { k: iconScale(look.icon, 40, 44) });
          b.text(look.name, -30, 24, 18);
          b.text(b.fit(bump.label, 104, 16), -30, 45, 16, { color: tone });
        },
        {
          rot: (swing > 0 ? Math.sin(swing * 5) * 8 * Math.exp(-swing * 1.2) : -14 * (1 - fly)) + Math.sin(t * 1.1 + i) * 0.8,
          k: (fly < 1 ? 1.6 - 0.6 * fly : 1) * hop.sx,
          a: (i < n - room ? 1 - (scroll - Math.floor(scroll - 1e-6)) : 1) * clamp((x + 60) / 60),
        },
      );
    });
  }

  // ---------------------------------------------------------------- 台上的东西

  private prop(b: Brush, t: number, s: Shot, now: Now): void {
    switch (s.kind) {
      case "edit":
        return this.editor(b, t, s, now);
      case "run":
        return this.machine(b, t, s, now);
      case "branch":
        return this.signpost(b, t, s);
      case "commit":
        return this.parcel(b, t, s);
      case "send":
        return this.truck(b, t, s);
      case "flip":
        return this.pile(b, t, s);
      case "kid":
        return this.kids(b, t, s, now);
      case "back":
        return this.visitor(b, t, s, now);
      case "wait":
        return this.hourglass(b, t, s, now);
      default:
        return this.sheet(b, t, s, now);
    }
  }

  private frame(b: Brush, a: Act, seed: number, tint: string): void {
    const { w, h } = this.place.sheet;
    b.slab(4, 4, w - 8, h - 8, "#ffffff");
    b.pen(seed, (p) => {
      p.rect(0, 0, w, h, 10, { fill: "#ffffff", w: 3.4 });
      p.poly([[4, 52], [w - 4, 52], [w - 6, 4], [6, 4]], { fill: tint, ink: false });
      p.line([[2, 53], [w - 2, 53]], { w: 2.4 });
    }, 1, 3, 0.7);
    const font = CHINESE.test(a.title) ? undefined : CODE;
    b.text(b.fit(a.title, w - 250, 22, font), 24, 29, 22, { font, color: LOOKS[a.cls].tone });
    if (a.cap) b.text(b.fit(a.cap, w - 52, 21), 26, 82, 21, { color: "#5c6770" });
  }

  /** 要紧的那行滚到手边：放大镜（或教鞭）够得着的高度。 */
  private scroll(s: Shot, t: number): number {
    const a = s.act!;
    const { sheet: S, floor } = this.place;
    const hot = a.rows.findIndex((r) => r.hot);
    const d = s.t1 - s.t0;
    const shown = Math.floor((S.h - firstRow(a)) / LINE);
    if (hot < 0 || !isSeeking(a.cls)) return Math.max(0, a.rows.length - shown) * LINE * ease(t, s.t0 + 0.4, s.t1);
    const reach = floor - (a.scan ? 226 : 258) * this.K;
    return Math.max(-10, S.y + firstRow(a) + hot * LINE - reach) * ease(t, s.t0 + 0.35, s.t0 + d * 0.48);
  }
  private lens(s: Shot, t: number): Pt {
    const a = s.act!;
    const d = s.t1 - s.t0;
    const x = this.place.sheet.x + gutter(a) + 50;
    const len = Math.min(330, this.place.sheet.w * 0.4, (a.rows.find((r) => r.hot)?.text.length ?? 20) * 8);
    return [mix(x, x + len, ease(t, s.t0 + d * 0.5, s.t1 - 0.35)), this.place.floor - 226 * this.K + Math.sin(t * 6) * 3];
  }
  private lensOn(s: Shot, t: number): boolean {
    return s.kind !== "flip" && !!s.act?.scan && s.act.rows.some((r) => r.hot) && t > s.t0 + 0.4 && t < s.t1 - 0.3;
  }

  /** 一张纸：标题、说明、一行行内容；有截图就贴截图。 */
  private sheet(b: Brush, t: number, s: Shot, now: Now): void {
    const a = s.act!;
    const { sheet: S } = this.place;
    const { ctx } = b;
    const come = pop(t, s.t0, 0.5);
    const d = s.t1 - s.t0;
    const look = LOOKS[a.cls];
    const top = firstRow(a);
    const up = this.scroll(s, t);
    const gut = gutter(a);
    b.at(S.x + (1 - come) * 500, S.y + (1 - come) * 60, () => {
      this.frame(b, a, s.open ? boilSeed(now.clock, 5) : 5, look.tint);
      b.at(S.w - 46, 50, () => b.prop(look.icon, t), { k: iconScale(look.icon, 48, 44) });
      if (a.image) return this.screenshot(b, a, t, s, now);
      if (s.open) return b.text(".".repeat(1 + (Math.floor(now.clock * 4) % 3)), S.w / 2, S.h / 2, 50, { align: "center", color: "#adb5bd" });
      if (!a.rows.length) return b.text(!a.ok ? "没成" : isSeeking(a.cls) || a.cls === "memory" ? "什么也没找到" : "做完了", S.w / 2, S.h / 2 + 20, 28, { align: "center", color: "#adb5bd" });
      ctx.save();
      ctx.beginPath();
      ctx.rect(4, a.cap ? 104 : 58, S.w - 8, S.h - (a.cap ? 112 : 66));
      ctx.clip();
      a.rows.forEach((r, i) => {
        const y = top + i * LINE - up;
        if (y < 40 || y > S.h + 20) return;
        const on = ease(t, s.t0 + 0.2 + i * 0.04, s.t0 + 0.35 + i * 0.04);
        if (a.cls === "plan") return this.todo(b, r, y, on, part(t, s.t0 + 0.7 + i * 0.12, s.t0 + 1 + i * 0.12), i);
        if (a.cls === "ask") return this.option(b, r, y + i * 14, on, ease(t, s.t1 - 1, s.t1 - 0.6), i);
        const hot = r.hot && (isSeeking(a.cls) || a.cls === "draw");
        if (hot) b.marker(gut + 14, y - 16, (S.w - gut - 40) * ease(t, s.t0 + d * 0.5 + (i % 2) * 0.1, s.t1 - 0.4), 32, "#fff3bf");
        b.text(r.no, gut, y, 16, { font: CODE, align: "right", color: "#adb5bd", a: on });
        b.text(b.fit(r.text, S.w - gut - 44, 18, CODE), gut + 22, y, 18, { font: CODE, color: hot || t < s.t0 + d * 0.5 ? "#343a40" : "#8a939b", a: on });
      });
      ctx.restore();
    }, { rot: (1 - come) * 8 });
  }
  private todo(b: Brush, r: Act["rows"][number], y: number, on: number, tick: number, i: number): void {
    const w = this.place.sheet.w;
    if (r.no === ">") b.marker(54, y - 17, (w - 90) * tick, 34, "#fff3bf");
    b.pen(3 + i, (p) => p.rect(26, y - 11, 22, 22, 4, { fill: r.no === "x" ? "#ebfbee" : null, w: 2.4 }), 1, 2.4, 0.7);
    if (r.no === "x" && tick > 0) b.pen(9 + i, (p) => p.curve([[30, y - 1], [36, y + 6], [50, y - 14]], { ink: C.greenD, w: 4.4 }), tick);
    b.text(b.fit(r.text, w - 100, 20), 64, y, 20, { color: r.no === "x" ? "#8a939b" : "#343a40", a: on });
  }
  private option(b: Brush, r: Act["rows"][number], y: number, on: number, picked: number, i: number): void {
    const w = Math.min(this.place.sheet.w - 60, b.measure(r.text, 20) + 56);
    b.at(0, 0, () => {
      b.pen(3 + i, (p) => p.rect(30, y - 20, w, 40, 10, { fill: r.hot && picked > 0.5 ? "#ebfbee" : "#ffffff", ink: r.hot && picked > 0.5 ? C.greenD : INK, w: 2.6 }), 1, 2.6, 0.7);
      b.text(b.fit(r.text, w - 36, 20), 50, y + 1, 20);
    }, { a: on });
  }
  /** 网页、桌面：把当时的截图贴上去。 */
  private screenshot(b: Brush, a: Act, t: number, s: Shot, now: Now): void {
    const { w, h } = this.place.sheet;
    const img = now.image(a.image!);
    const top = a.cap ? 104 : 62;
    const [bw, bh] = [w - 32, h - top - 14];
    const k = Math.min(bw / a.image!.width, bh / a.image!.height);
    const [iw, ih] = [a.image!.width * k, a.image!.height * k];
    const [x, y] = [(w - iw) / 2, top + (bh - ih) / 2];
    b.at(0, 0, () => {
      if (img) b.ctx.drawImage(img, x, y, iw, ih);
      else b.text("取截图…", w / 2, h / 2 + 20, 24, { align: "center", color: "#adb5bd" });
      b.pen(4, (p) => p.rect(x, y, iw, ih, 6, { fill: null, w: 2.4 }), 1, 2.4, 0.6);
    }, { a: ease(t, s.t0 + 0.15, s.t0 + 0.45) });
  }

  /** 放大镜里那行字放大，人站在旁边举着。 */
  private glass(b: Brush, t: number, s: Shot): void {
    const [x, y] = this.lens(s, t);
    const a = s.act!;
    const hot = a.rows.find((r) => r.hot)!;
    const { sheet: S } = this.place;
    const { ctx } = b;
    const [zoom, R] = [1.75, 74];
    const left = S.x + gutter(a) + 22;
    ctx.save();
    ctx.beginPath();
    ctx.arc(x, y, R, 0, 7);
    ctx.fillStyle = b.color("#fffbe6");
    ctx.fill();
    ctx.clip();
    b.text(b.fit(hot.text, S.w - gutter(a) - 44, 18, CODE), x + (left - x) * zoom, y, 18 * zoom, { font: CODE });
    ctx.restore();
    b.pen(boilSeed(t), (p) => {
      p.ellipse(x, y, R, R, { fill: null, w: 11 });
      p.arc(x, y, R - 14, 200, 250, { ink: "#ffffff", w: 6 });
    });
  }

  /** 一口气翻过去的几张：没有要紧的。 */
  private pile(b: Brush, t: number, s: Shot): void {
    const { sheet: S } = this.place;
    const step = (s.t1 - s.t0 - 0.55) / s.acts.length;
    s.acts.forEach((a, i) => {
      const from = s.t0 + i * step;
      const come = pop(t, from, 0.4);
      if (!come) return;
      const next = ease(t, from + step, from + step + 0.3);
      const on = i === s.acts.length - 1 ? 1 : 1 - next * 0.5;
      const lean = ((i * 47) % 7) - 3;
      const [w, h] = [S.w * 0.8, S.h * 0.86];
      b.at(S.x + S.w / 2 + (1 - come) * 500 + (i - (s.acts.length - 1) / 2) * 16, S.y + S.h / 2 + (i - (s.acts.length - 1) / 2) * 10, () => {
        b.slab(-w / 2 + 3, -h / 2 + 3, w - 6, h - 6, "#ffffff", 18, 7);
        b.pen(5 + i, (p) => {
          p.rect(-w / 2, -h / 2, w, h, 9, { fill: "#ffffff", w: 3 });
          p.poly([[-w / 2 + 4, -h / 2 + 46], [w / 2 - 4, -h / 2 + 46], [w / 2 - 6, -h / 2 + 4], [-w / 2 + 6, -h / 2 + 4]], { fill: LOOKS[a.cls].tint, ink: false });
        }, 1, 3, 0.7);
        const font = CHINESE.test(a.title) ? undefined : CODE;
        b.text(b.fit(a.title, w - 60, 21, font), -w / 2 + 22, -h / 2 + 26, 21, { font, color: LOOKS[a.cls].tone });
        if (on < 1) return;
        const lines = a.cls === "edit" ? [...a.fresh, ...a.rest] : a.rows.map((r) => r.text);
        lines.slice(0, Math.floor((h - 90) / 34)).forEach((l, k) => b.text(b.fit(l, w - 60, 17, CODE), -w / 2 + 24, -h / 2 + 76 + k * 34, 17, { font: CODE, color: a.cls === "edit" ? "#51a869" : "#8a939b" }));
        if (!lines.length) b.text(isSeeking(a.cls) ? "什么也没找到" : "做完了", 0, 20, 24, { align: "center", color: "#adb5bd" });
      }, { rot: lean * 0.8 + (1 - come) * 10 });
    });
  }

  // ---- 改文件：划掉旧的、写新的；剩下的从纸卷里拉下来。

  private writing(s: Shot): { strike: [number, number]; write: [number, number]; done: number } {
    const a = s.act!;
    const from = s.t0 + s.hold;
    if (s.wrote) return { strike: [from, from], write: [from, from], done: from };
    const strike = a.old.length ? 0.55 : 0;
    const tail = a.rest.length > 2 ? 0.95 : 0.55;
    const start = from + strike;
    const done = Math.max(start + 0.5, s.t1 - tail);
    return { strike: [from, start], write: [start, done], done };
  }
  /** 纸上第一行写在多高：笔够得着。 */
  private editTop(a: Act): number {
    const { sheet: S, floor } = this.place;
    return Math.max(a.cap ? 124 : 96, floor - 268 * this.K - S.y);
  }
  private editor(b: Brush, t: number, s: Shot, now: Now): void {
    const a = s.act!;
    const { sheet: S } = this.place;
    const { ctx } = b;
    const p = this.writing(s);
    const come = pop(t, s.t0, 0.55);
    const pull = ease(t, p.done + 0.05, s.t1 - 0.1);
    const room = S.w - EDIT_RIGHT;
    const top = this.editTop(a);
    b.at(S.x + (1 - come) * 500, S.y, () => {
      this.frame(b, a, t < p.done ? boilSeed(now.clock, 5) : 5, a.created ? "#ebfbee" : "#e7f5ff");
      if (a.created && !s.open) b.text("新文件", S.w - 196, 29, 20, { color: C.greenD });
      if (!s.open) b.text(a.add ? `+${a.add}` : "", S.w - 116, 29, 22, { font: CODE, color: C.greenD });
      if (a.del && !s.open) b.text(`−${a.del}`, S.w - 58, 29, 22, { font: CODE, color: C.redD });
      ctx.save();
      ctx.beginPath();
      ctx.rect(4, a.cap ? 100 : 58, S.w - 8, S.h - (a.cap ? 108 : 66));
      ctx.clip();
      if (s.open && a.live.length) {
        // 模型正写着：写到哪显示到哪，往上滚。
        const lines = a.live.slice(-7);
        lines.forEach((l, i) => b.text(b.fit(l, room, EDIT_SIZE, CODE), EDIT_X, top + i * EDIT_LINE * 0.86, EDIT_SIZE, { font: CODE, color: i === lines.length - 1 ? "#2b8a3e" : "#51a869" }));
        ctx.restore();
        return;
      }
      const up = a.rest.length > 2 ? pull * Math.min(150, 70 + a.rest.length * 8) : 0;
      const n = a.old.length;
      a.old.forEach((l, i) => {
        const y = top + i * EDIT_LINE - up;
        const line = b.fit(l, room, EDIT_SIZE, CODE);
        const struck = part(t, mix(...p.strike, i / n), mix(...p.strike, (i + 1) / n));
        b.text(line, EDIT_X, y, EDIT_SIZE, { font: CODE, color: struck > 0.6 ? "#c92a2a" : "#343a40", a: struck >= 1 ? 0.6 : 1 });
        if (!struck) return;
        const indent = line.length - line.trimStart().length;
        const x0 = EDIT_X + b.measure(line.slice(0, indent), EDIT_SIZE, CODE) - 6;
        const x1 = EDIT_X + b.measure(line, EDIT_SIZE, CODE) + 6;
        b.pen(9 + i, (z) => z.curve([[x0, y + 2], [(x0 + x1) / 2, y - 4], [x1, y + 2]], { ink: C.redD, w: 4 }), struck);
      });
      const y1 = top + n * EDIT_LINE;
      a.fresh.forEach((l, i) => {
        const line = b.fit(l, room, EDIT_SIZE, CODE);
        const k = clamp(part(t, ...p.write) * a.fresh.length - i);
        if (!k) return;
        const said = line.slice(0, Math.ceil(k * line.length));
        const y = y1 + i * EDIT_LINE - up;
        b.marker(EDIT_X - 10, y - 19, b.measure(said, EDIT_SIZE, CODE) + 22, 38, "#d3f9d8", 0.8);
        b.text(said, EDIT_X, y, EDIT_SIZE, { font: CODE, color: "#2b8a3e" });
      });
      a.rest.forEach((l, i) => {
        const y = y1 + (a.fresh.length + i) * EDIT_LINE * 0.8 - up + 10;
        b.text(b.fit(l, S.w - 90, 18, CODE), EDIT_X, y, 18, { font: CODE, color: "#51a869", a: ease(pull, i / (a.rest.length + 2), (i + 2) / (a.rest.length + 2)) });
      });
      ctx.restore();
    });
  }
  /** 笔尖现在在哪；没在写是 `null`。 */
  private tip(b: Brush, s: Shot, t: number): Pt | null {
    const a = s.act!;
    const { sheet: S } = this.place;
    const p = this.writing(s);
    const top = S.y + this.editTop(a);
    const room = S.w - EDIT_RIGHT;
    const width = (l: string, k: number) => {
      const line = b.fit(l, room, EDIT_SIZE, CODE);
      return b.measure(line.slice(0, Math.ceil(k * line.length)), EDIT_SIZE, CODE);
    };
    if (s.open) {
      if (t < s.t0 + 0.4) return null;
      const lines = a.live.slice(-7);
      const want: Pt = lines.length ? [S.x + EDIT_X + width(lines[lines.length - 1], 1), top + (lines.length - 1) * EDIT_LINE * 0.86 + 8] : [S.x + EDIT_X + 30, top];
      const key = s.keys[0];
      const at: Pt = this.nib?.key === key ? [mix(this.nib.at[0], want[0], 0.28), mix(this.nib.at[1], want[1], 0.28)] : want;
      this.nib = { key, at };
      return at;
    }
    if (t < p.strike[0]) return null;
    const n = a.old.length;
    if (t < p.strike[1]) {
      const v = part(t, ...p.strike) * n;
      const i = Math.min(n - 1, Math.floor(v));
      return [S.x + EDIT_X + width(a.old[i], v - i), top + i * EDIT_LINE + 6];
    }
    if (t >= p.done || !a.fresh.length) return null;
    const v = part(t, ...p.write) * a.fresh.length;
    const i = Math.min(a.fresh.length - 1, Math.floor(v));
    return [S.x + EDIT_X + width(a.fresh[i], v - i), top + (n + i) * EDIT_LINE + 8];
  }

  // ---- 跑命令：塞进机器，抖一阵，吐出结果。

  private machineBox(): { x: number; w: number; h: number } {
    const { sheet: S } = this.place;
    const w = Math.min(700, S.w - 110);
    return { x: S.x + S.w - w / 2 - (S.w > 900 ? 60 : 6), w, h: Math.min(440, S.h - 10) };
  }
  private machine(b: Brush, t: number, s: Shot, now: Now): void {
    const a = s.act!;
    const { floor } = this.place;
    const { x, w, h } = this.machineBox();
    const come = pop(t, s.t0, 0.6);
    const result = s.t0 + RESULT_AT;
    const done = !s.open && t >= result;
    const busy = !done && !now.asking && t > s.t0 + 0.75;
    const [bad, joy] = [done && !a.ok, done && a.ok];
    const seed = busy ? boilSeed(now.clock, 2) : 2;
    const shake = busy ? movedBy("tremble", 0.5, now.clock) : { x: 0, y: 0 };
    const gulp = movedBy("squash", (t - s.t0 - 0.7) / 0.6, t);
    const hop = joy ? movedBy("bounce", (t - result) / 1.4, t).y : 0;
    b.at(x + (1 - come) * 700 + shake.x * 0.6, floor + hop * 0.5 + shake.y * 0.5, () => {
      b.pen(seed, (p) => {
        for (const side of [-1, 1]) p.rect(side * w * 0.37 - 24, -26, 48, 26, 4, { fill: "#868e96" });
        p.rect(-w / 2, -h, w, h - 20, 26, { fill: bad ? "#ffe3e3" : joy ? "#ebfbee" : "#e7f5ff", w: 4 });
        p.rect(-w / 2 - 26, -196, 40, 120, 8, { fill: "#495057" });
        p.rect(-w / 2 + 34, -h + 74, w - 68, h - 150, 14, { fill: "#fffdf7", w: 3.2 });
      }, 1, 3.4, 0.8);
      b.at(w * 0.36, -h + 12, () => b.prop("gears", busy ? now.clock * 2.4 : 1, { seed }), { k: 0.74 });
      b.at(-w * 0.375, -h + 4, () => b.prop("siren", t, { state: bad ? "on" : "off", color: joy ? "#51cf66" : undefined, seed }), { k: 0.8 });
      // 有说明就写说明，命令写小一号跟在下面的屏幕顶上。
      const name = a.cap || a.title;
      const font = CHINESE.test(name) ? undefined : CODE;
      b.text(b.fit(name, w - 230, 24, font), 0, -h + 42, 24, { font, align: "center", color: "#1864ab" });
      if (a.cap) b.text(b.fit(a.title, w - 110, 15, CODE), -w / 2 + 50, -h + 90, 15, { font: CODE, color: "#adb5bd" });
      if (!done) return this.running(b, t, s, now, w, h);
      const big = a.tests ? (a.ok ? `${a.tests.pass} 个测试都过了` : a.tests.fail ? `挂了 ${a.tests.fail} 个` : "报错了") : a.ok ? "通过" : "报错了";
      b.at(0, -h + (a.rows.length ? (a.cap ? 132 : 118) : h / 2), () => b.text(big, 0, 0, 36, { align: "center", color: a.ok ? C.greenD : C.redD }), { k: pop(t, result, 0.5) });
      a.rows.slice(0, screenRoom(h, SCREEN_ROWS)).forEach((r, i) =>
        b.text(b.fit(r.text, w - 116, 16, CODE), -w / 2 + 56, -h + SCREEN_ROWS + i * 34, 16, { font: CODE, color: r.hot ? C.redD : "#6c757d", a: ease(t, result + 0.15 + i * 0.08, result + 0.3 + i * 0.08) }),
      );
    }, { kx: gulp.sx, ky: gulp.sy });
    // 那张纸从手里进机器。
    const feed = ease(t, s.t0 + 0.45, s.t0 + 0.85);
    if (feed > 0 && feed < 1 && !now.asking) {
      const { ctx } = b;
      ctx.save();
      ctx.beginPath();
      ctx.rect(0, 0, x - w / 2 - 20, this.place.H);
      ctx.clip();
      b.at(x - w / 2 - 68 + 90 * feed, floor - 104, () => b.prop("document", t), { k: 0.8, rot: 6 });
      ctx.restore();
    }
    if (bad) {
      b.fx("impact", t, result, x, floor - 230, 330);
      b.fx("smoke", t, result, x + 70, floor - h - 30, 60, 2.4);
    }
    if (joy && a.tests) b.fx("confetti", t, result, x - 150, floor - 420, 420, 2.2);
  }
  /** 还没出结果：屏幕上滚着最近几行，跑久了报个数。 */
  private running(b: Brush, t: number, s: Shot, now: Now, w: number, h: number): void {
    const out = s.open ? now.output : null;
    if (now.asking) return b.text("等你点头", 0, -h / 2, 30, { align: "center", color: "#adb5bd" });
    const dots = t > s.t0 + 0.75 ? ".".repeat(1 + (Math.floor(now.clock * 5) % 3)) : "";
    if (!out?.lines.length) b.text(dots, 0, -h + h / 2, 50, { align: "center", color: "#adb5bd" });
    else {
      const counted = out.pass + out.fail > 0;
      if (counted) b.text(out.fail ? `过了 ${out.pass} 个，挂了 ${out.fail} 个` : `已经过了 ${out.pass} 个`, 0, -h + 130, 26, { align: "center", color: out.fail ? C.redD : C.greenD });
      const from = counted ? SCREEN_ROWS : SCREEN_ROWS - 52;
      out.lines.slice(-screenRoom(h, from)).forEach((l, i) => b.text(b.fit(l, w - 116, 16, CODE), -w / 2 + 56, -h + from + i * 34, 16, { font: CODE, color: "#6c757d" }));
    }
    if (now.waited > 5) b.text(`${Math.floor(now.waited)} 秒`, w / 2 - 60, -h + h - 56, 20, { align: "right", color: "#868e96" });
  }

  // ---- 提交、开分支、交出去

  private center(): number {
    const { sheet: S } = this.place;
    return S.x + S.w / 2;
  }
  private signpost(b: Brush, t: number, s: Shot): void {
    const a = s.act!;
    const { sheet: S, floor } = this.place;
    const come = pop(t, s.t0, 0.5);
    const w = Math.min(620, S.w - 90, b.measure(a.title, 26, CODE) + 70);
    const hit = t < s.t1 - 0.5 ? Math.abs(Math.sin((t - s.t0) * 7)) : 0;
    b.at(this.center() + 30, floor + 6 + hit * 3, () => {
      b.pen(4, (p) => {
        p.tube([[0, 0], [0, -300]], 22, 22, { fill: "#d9a066" });
        p.poly([[-w / 2, -300], [w / 2, -300], [w / 2 + 40, -258], [w / 2, -216], [-w / 2, -216]], { fill: "#fff3bf", w: 3.4 });
      });
      b.text(b.fit(a.title, w - 40, 26, CODE), 0, -257, 26, { font: CODE, align: "center", color: "#7a4b12" });
      b.text(a.ok ? "换到这条分支" : "没成", 0, -340, 28, { align: "center", color: a.ok ? C.orangeD : C.redD });
    }, { k: come });
  }
  private parcel(b: Brush, t: number, s: Shot): void {
    const a = s.act!;
    const { sheet: S, floor } = this.place;
    const x = this.center() + 48;
    const stamp = s.t0 + (s.t1 - s.t0) * 0.55;
    const down = clamp((t - stamp) / 0.18);
    b.at(x, floor, () => b.prop("package", t, { seed: 5 }), { k: 3.2 * pop(t, s.t0, 0.55) });
    const w = Math.min(860, S.w - 10, b.measure(a.title, 26) + 60);
    b.at(this.center(), floor - 398, () => {
      b.pen(6, (p) => p.rect(-w / 2, -32, w, 64, 8, { fill: "#fff9db", w: 3 }));
      b.text(b.fit(a.title, w - 40, 26), 0, 1, 26, { align: "center" });
    }, { k: pop(t, s.t0 + 0.35, 0.5) });
    const tone = a.ok ? C.greenD : C.redD;
    if (down > 0)
      b.at(x + 40, floor - 128, () => {
        b.pen(7, (p) => p.rect(-86, -34, 172, 68, 10, { fill: null, ink: tone, w: 6 }));
        b.text(!a.ok ? "没提交上" : a.pushed ? "已推送" : "已提交", 0, 1, 34, { align: "center", color: tone });
      }, { rot: -12, k: 2 - down, a: down });
    b.fx("impact", t, stamp + 0.12, x + 40, floor - 128, 130);
  }
  private truck(b: Brush, t: number, s: Shot): void {
    const a = s.act!;
    const { W, sheet: S, floor } = this.place;
    const d = s.t1 - s.t0;
    const leave = s.t0 + d * 0.42;
    const go = a.ok ? ease(t, leave, s.t1 + 0.3) : 0;
    const x = this.center() - 40 + go * go * (W - this.center() + 260);
    if (go > 0.02) b.fx("speed", t, leave, x - 240, floor - 120, 120);
    b.at(x, floor - (go > 0.02 ? Math.abs(Math.sin(t * 16)) * 3 : 0), () => b.prop("truck", t, { seed: boilSeed(t, 2) }), { k: 2.5 * pop(t, s.t0, 0.5) });
    const w = Math.min(520, S.w - 20);
    b.at(this.center(), floor - 420, () => {
      b.pen(6, (p) => p.rect(-w / 2, -60, w, a.cap ? 136 : 100, 12, { fill: a.ok ? "#f3f0ff" : "#fff5f5", ink: a.ok ? C.violetD : C.redD, w: 3.4 }));
      b.text(b.fit(a.title, w - 40, 42), 0, a.cap ? -18 : -8, 42, { align: "center", color: a.ok ? C.violetD : C.redD });
      if (a.cap) b.text(b.fit(a.cap, w - 40, 22), 0, 40, 22, { align: "center" });
    }, { k: pop(t, s.t0 + 0.25, 0.5) });
  }

  private hourglass(b: Brush, t: number, s: Shot, now: Now): void {
    const { floor } = this.place;
    const x = this.center();
    b.shadow(x, floor, 120);
    b.at(x, floor, () => b.prop("hourglass", now.clock, { seed: boilSeed(now.clock, 2) }), { k: 3.6 * pop(t, s.t0, 0.5) });
    b.text(b.fit(s.act!.title, this.place.sheet.w - 40, 24), x, floor - 400, 24, { align: "center", color: "#5c6770", a: ease(t, s.t0 + 0.2, s.t0 + 0.5) });
  }

  // ---- 派出去的人

  private kids(b: Brush, t: number, s: Shot, now: Now): void {
    const { W, sheet: S, floor } = this.place;
    const n = s.acts.length;
    const start = S.x - 10;
    const w = Math.min(330, S.w / n - 18);
    const home = s.t1 - 1.6;
    const back = !s.open && t >= home;
    s.acts.forEach((a, i) => {
      const spot = S.x + (S.w * (i + 0.5)) / n;
      const leave = s.t0 + 0.35 + i * 0.12;
      // 后台跑的领了活就走出去，不在这儿等。
      const path: Path = a.away ? [[s.t0, start], [leave, start], [leave + 2, W + 80]] : [[s.t0, start], [leave, start], [leave + 0.9, spot]];
      const g = gait(path, t, 1);
      const done = !a.away && back && t > home + i * 0.12;
      const beat = (["read", "search", "type"] as const)[Math.floor((now.clock + i * 1.3) / 4) % 3];
      const st: CastState = {
        ...now.kid(a.who),
        pose: g.amount > 0.2 ? "carry" : done ? (a.ok ? "cheer" : "shrug") : beat,
        hold: g.amount > 0.2 ? "letter" : undefined,
        emote: "",
        mood: done ? (a.ok ? "joy" : "confused") : "determined",
        since: done ? t - home : 2,
        ...(g.amount > 0.02 ? { walk: { phase: g.phase, amount: g.amount } } : {}),
      };
      if (t < s.t0 + 0.2) return;
      b.shadow(g.x, floor, 46);
      b.at(g.x, floor, () => b.body(actorAt(st, now.clock).marks), { k: 1.35 });
      b.at(spot, S.y + 16, () => {
        const lines = b.wrap(a.title, w - 40, 20, 3);
        const found = done ? a.rows.slice(0, 4) : [];
        const h = 34 + lines.length * 28 + (found.length ? 12 + found.length * 25 : 0);
        b.pen(3 + i, (p) => p.rect(-w / 2, 0, w, h, 9, { fill: done ? (a.ok ? "#ebfbee" : "#fff5f5") : "#f3f0ff", ink: done ? (a.ok ? C.greenD : C.redD) : C.violetD, w: 2.8 }), 1, 2.8, 0.7);
        lines.forEach((l, k) => b.text(l, -w / 2 + 20, 30 + k * 28, 20));
        found.forEach((r, k) => b.text(b.fit(r.text, w - 40, 15), -w / 2 + 20, 38 + lines.length * 28 + k * 25, 15, { color: "#5c6770" }));
      }, { k: pop(t, leave + 0.7, 0.45) });
    });
  }
  /** 派出去的人带着话回来。 */
  private visitor(b: Brush, t: number, s: Shot, now: Now): void {
    const { W, sheet: S, floor } = this.place;
    const a = s.act!;
    const g = gait([[s.t0, W + 60], [s.t0 + 1, S.x + 60]], t, 1);
    const st: CastState = { ...now.kid(a.who), pose: g.amount > 0.2 ? "carry" : "talk", hold: g.amount > 0.2 ? "document" : null, mood: a.ok ? "happy" : "worried", emote: "", flip: true, since: 2, walk: { phase: g.phase, amount: g.amount }, talk: g.amount > 0.2 ? 0 : chatter(t) };
    const w = Math.min(620, S.w - 150);
    b.at(S.x + 130 + w / 2, S.y + 20, () => {
      const lines = a.rows.flatMap((r) => b.wrap(r.text, w - 48, 20, 3)).slice(0, Math.floor((S.h - 90) / 30));
      b.pen(5, (p) => p.rect(-w / 2, 0, w, lines.length * 30 + 40, 10, { fill: "#f8f6ff", ink: C.violetD, w: 3 }), 1, 3, 0.7);
      lines.forEach((l, i) => b.text(l, -w / 2 + 24, 35 + i * 30, 20, { a: ease(t, s.t0 + 1.2 + i * 0.06, s.t0 + 1.35 + i * 0.06) }));
    }, { k: pop(t, s.t0 + 1, 0.5) });
    b.shadow(g.x, floor, 46);
    b.at(g.x, floor, () => b.body(actorAt(st, now.clock).marks), { k: 1.35 });
  }

  // ---- 想

  /** 线索墙：看到的关键行剪下来贴在这儿，想的时候对着它想。刚找到的从纸上飞过来。 */
  private wall(b: Brush, t: number, s: Shot, clues: WallClue[], before: Shot | null): void {
    const { sheet: S } = this.place;
    const single = clues.length <= 4 || this.place.tall;
    const cols = single ? 1 : 2;
    const per = Math.ceil(clues.length / cols);
    const w = single ? Math.min(780, S.w - (this.place.tall ? 8 : 100)) : (S.w - 32) / 2;
    const step = Math.min(single ? 112 : 98, (S.h - 8) / Math.max(3, per));
    const middle: Pt = [S.x + S.w / 2, S.y + S.h / 2];
    clues.forEach((c, i) => {
      const fresh = !!before && c.t >= before.t1 - 0.01;
      const come = fresh ? pop(t, Math.max(c.t, s.t0) + 0.05 * i, 0.55) : 1;
      if (!come) return;
      const x = S.x + w / 2 + (single ? (i % 2) * (S.w - w - 8) : (i % 2) * (w + 28));
      const y = S.y + 40 + (single ? i : Math.floor(i / 2)) * step;
      b.at(mix(middle[0], x, come), mix(middle[1], y, come), () => {
        b.slab(-w / 2 + 3, -33, w - 6, 66, "#fffdf2", 12, 5);
        b.pen(3 + i, (p) => {
          p.poly([[-w / 2, -36], [w / 2, -34], [w / 2 - 5, -12], [w / 2 + 3, 8], [w / 2 - 3, 36], [-w / 2 + 3, 34], [-w / 2 - 4, 10], [-w / 2 + 3, -10]], { fill: fresh ? "#fff3bf" : "#fffdf2", w: 2.4 });
          p.ellipse(0, -34, 6, 6, { fill: "#ff6b6b", w: 2.2 });
        }, 1, 2.4, 0.7);
        b.text(b.fit(c.file, w - 60, 16, CODE), -w / 2 + 18, -14, 16, { font: CODE, color: C.blueD });
        b.text(b.fit(c.text, w - 36, 18, CODE), -w / 2 + 18, 13, 18, { font: CODE });
      }, { rot: ((((i * 37) % 5) - 2) * 0.7) + (1 - come) * 10, k: 0.5 + 0.5 * come });
    });
  }
  private thought(b: Brush, t: number, s: Shot, now: Now, alone: boolean): void {
    const { sheet: S, talk, floor, home, tall } = this.place;
    const d = s.t1 - s.t0;
    const lines = s.open ? [s.text] : s.think;
    const each = (d - 0.3) / lines.length;
    const i = clamp(Math.floor((t - s.t0 - 0.15) / each), 0, lines.length - 1);
    const since = s.open ? 99 : t - s.t0 - 0.15 - i * each;
    const top = floor - 208 * this.K;
    const big = alone && !tall;
    const R = big
      ? { x: S.x + S.w * 0.43, y: S.y + S.h * 0.34, rx: Math.min(300, S.w * 0.42), ry: 132, size: 30, puff: 70 }
      : tall
        ? { x: talk.x + talk.w / 2 + 30, y: talk.y + talk.h / 2, rx: Math.min(260, talk.w / 2 - 40), ry: Math.min(100, talk.h / 2 - 8), size: 23, puff: 42 }
        : { x: home, y: Math.max(196, top - 134), rx: 172, ry: 104, size: 21, puff: 47 };
    const come = pop(t, s.t0, 0.45) * (s.open ? 1 : 1 - ease(t, s.t1 - 0.2, s.t1));
    const [hx, hy]: Pt = [home + 36, top + 6];
    b.at(hx, hy, () =>
      b.at(-hx, -hy, () => {
        const seed = boilSeed(now.clock, 3);
        b.pen(seed, (p) => {
          const n = big ? 12 : 11;
          for (let j = 0; j < n; j++) {
            const a = (j / n) * Math.PI * 2;
            const r = R.puff * (1 + 0.12 * Math.sin(j * 2.3));
            p.ellipse(R.x + Math.cos(a) * R.rx * 0.84, R.y + Math.sin(a) * R.ry * 0.78 + Math.sin(now.clock * 1.5 + j) * 2, r, r * 0.88, { fill: "#f8f9ff", w: 3 });
          }
          p.ellipse(R.x, R.y, R.rx * 0.92, R.ry * 0.9, { fill: "#f8f9ff", ink: false });
          // 从云朵到头顶的几个小圈。
          const from: Pt = big ? [R.x - R.rx * 0.95, R.y + R.ry * 0.9] : tall ? [hx + (R.x - hx) * 0.3, R.y + R.ry + 14] : [hx + 14, R.y + R.ry + 18];
          for (const [k, r] of [[0.15, big ? 14 : 9], [0.55, big ? 10 : 6], [0.88, 5]] as const) p.ellipse(mix(from[0], hx, k), mix(from[1], hy, k), r, r * 0.88, { fill: "#f8f9ff", w: 2.6 });
        });
        const rows = b.wrap(lines[i] ?? "", R.rx * 1.62, R.size, big ? 5 : 5);
        let left = Math.floor(since * 90) + 3;
        rows.forEach((l, k) => {
          b.text(l.slice(0, Math.max(0, left)), R.x - b.measure(l, R.size) / 2, R.y + (k - (rows.length - 1) / 2) * R.size * 1.34, R.size, { color: "#4c51bf" });
          left -= l.length;
        });
      }),
      { k: come },
    );
  }

  // ---- 你说的话、他写给你的话

  private note(b: Brush, t: number, s: Shot): void {
    const { W, H, sheet: S, home } = this.place;
    const land = ease(t, s.t0 + 0.1, s.t0 + 0.95);
    // 信从底下的输入框飞到他手里。
    if (t < s.t0 + 0.97) b.at(mix(W / 2, home + 40, land), mix(H + 30, this.place.floor - 150, land) - Math.sin(land * Math.PI) * 160, () => b.prop("letter", t), { rot: -200 * (1 - land), k: 0.7 + 0.2 * land });
    const open = pop(t, s.t0 + 0.95, 0.5) * (1 - ease(t, s.t1 - 0.25, s.t1));
    if (open <= 0) return;
    const w = Math.min(800, S.w - 20);
    const size = this.place.tall ? 25 : 30;
    const lines = b.wrap(s.text.split(/\n\s*\n/)[0], w - 76, size, 6);
    const h = lines.length * size * 1.46 + 60;
    b.at(this.center(), S.y + S.h * 0.42, () => {
      b.slab(-w / 2 + 4, -h / 2 + 4, w - 8, h - 8, "#fff9db");
      b.pen(5, (p) => p.rect(-w / 2, -h / 2, w, h, 10, { fill: "#fff9db", w: 3.4 }));
      let left = Math.floor((t - s.t0 - 1.05) * Math.max(48, s.text.length / 1.4));
      lines.forEach((l, i) => {
        b.text(l.slice(0, Math.max(0, left)), -w / 2 + 38, -h / 2 + 30 + size * 0.73 + i * size * 1.46, size);
        left -= l.length;
      });
    }, { k: open, rot: -1.2 });
  }
  /** 他写给你的那张纸：字是真的 Markdown（Theater.tsx 叠在上面），这里只画纸。 */
  private paper(b: Brush, t: number, s: Shot): void {
    const S = paperOf(this.place, s.text);
    const bad = s.kind === "end" && !s.ok;
    b.at(S.x + S.w / 2, S.y + S.h / 2, () => {
      b.slab(-S.w / 2 + 4, -S.h / 2 + 4, S.w - 8, S.h - 8, bad ? "#fff5f5" : "#ffffff");
      b.pen(5, (p) => {
        p.rect(-S.w / 2, -S.h / 2, S.w, S.h, 10, { fill: bad ? "#fff5f5" : "#ffffff", ink: bad ? C.redD : INK, w: 3.2 });
        p.rect(-46, -S.h / 2 - 13, 92, 26, 5, { fill: "#fff3bf", w: 2.2 });
      }, 1, 3.2, 0.7);
    }, { k: 0.6 + 0.4 * pop(t, s.t0, 0.5), a: ease(t, s.t0, s.t0 + 0.2) });
  }

  // ---------------------------------------------------------------- 人

  private actor(b: Brush, t: number, s: Shot, now: Now): void {
    const { place, K } = this;
    const { sheet: S, floor } = place;
    const w = gait(this.path, t, K);
    let i = 0;
    while (i < this.acts.length - 1 && t >= this.acts[i + 1].t) i++;
    let c: Posture = this.acts[i];
    let was = this.acts[Math.max(0, i - 1)];
    let since = t - c.t + now.waited;
    // 停着等：换着花样等；等你点头就招手。
    const beats = now.asking ? [{ from: 0, pose: "wave", mood: "curious", emote: "?" } as const] : now.waited > 0.2 ? (s.open ? WAITING[s.kind] : s.ok ? RESTING : undefined) : undefined;
    if (beats) {
      const cycle = beats[beats.length - 1].from + 8;
      const loop = s.kind === "think" || s.kind === "idle" ? now.waited % cycle : now.waited;
      const k = beats.reduce((n, x, j) => (loop >= x.from ? j : n), 0);
      was = k ? { t: 0, ...beats[k - 1] } : c;
      c = { t: 0, emote: "", hold: null, ...beats[k] };
      since = loop - beats[k].from;
    }
    let st: CastState = { ...this.person, pose: c.pose, mood: c.mood, since, ...(since < 1 ? { fromPose: was.pose, fromMood: was.mood } : {}), hold: c.hold, emote: c.emote ?? "", gaze: c.gaze, flip: c.flip };
    let x = w.x;
    let amount = w.amount;
    let held: { kind: "pencil" | "pointer"; to: Pt } | null = null;
    if (s.kind === "edit") {
      const tip = this.tip(b, s, t);
      if (tip) {
        const near = ease(t, s.t0 + 0.42, s.t0 + 0.62);
        const nib: Pt = [tip[0], tip[1] + Math.sin(now.clock * 38) * 2.5];
        x = mix(w.x, nib[0] + 88 * K, near);
        held = { kind: "pencil", to: nib };
        amount = 0;
        st = { ...st, hold: null, reach: grip([(nib[0] - x) / K, (nib[1] - floor) / K], -1, 74) };
        const v = s.open ? 0 : (this.tip(b, s, t + 0.05)?.[0] ?? tip[0]) - tip[0];
        if (Math.abs(v) > 6) st.walk = { phase: x / 26, amount: clamp(Math.abs(v) / 30) * 0.8 };
      }
    } else if (this.lensOn(s, t)) {
      const [lx] = this.lens(s, t);
      x = lx - 108 * K;
      st = { ...st, hold: null, reach: [64, -140], mood: "curious" };
      amount = 0;
      const v = this.lens(s, t + 0.05)[0] - lx;
      if (v > 1) st.walk = { phase: x / 24, amount: clamp(v / 14) * 0.8 };
    } else if (s.act && POINTS.has(s.act.cls) && !s.act.scan && !now.asking && t > s.t0 + 0.4 && s.act.ok && s.kind !== "flip") {
      const rows = s.act.rows;
      const d = s.t1 - s.t0;
      const hot = rows.findIndex((r) => r.hot);
      const y0 = S.y + firstRow(s.act) - this.scroll(s, t);
      const shown = Math.min(rows.length - 1, 8);
      const down = clamp((t - s.t0 - 0.4) / (d * 0.45)) * shown;
      const row = hot >= 0 ? mix(down, hot, ease(t, s.t0 + d * 0.45, s.t0 + d * 0.6)) : down;
      if (rows.length || s.act.image) {
        held = { kind: "pointer", to: [S.x + 66 + Math.sin(now.clock * 5) * 5, rows.length ? clamp(y0 + row * LINE + 12, S.y + 72, S.y + S.h - 20) : S.y + S.h * 0.5] };
        st = { ...st, hold: null, reach: [66, -142] };
      }
    }
    if (amount > 0.45 && !st.reach) st = { ...st, ...(st.pose === "carry" ? {} : { pose: "stand", fromPose: undefined, hold: null }), emote: "", flip: w.v < 0 };
    if (amount > 0.02 && !st.reach) st.walk = { phase: w.phase, amount };
    const talking = s.kind === "say" || s.kind === "tell";
    if (talking && (s.open || t < s.t1 - 0.9)) st.talk = chatter(now.clock);
    const cheer = s.kind === "run" && !s.open && s.ok && s.act!.tests && t > s.t0 + RESULT_AT ? Math.abs(Math.sin((t - s.t0 - RESULT_AT) * 5)) * 30 : 0;
    b.shadow(x, floor, 58 * K, cheer);
    const out = actorAt(st, now.clock);
    const hand: Pt = [x + out.at.handA[0] * K, floor + out.at.handA[1] * K];
    if (held) wield(b, now.clock, held.kind, held.to, hand);
    if (this.lensOn(s, t)) {
      const [lx, ly] = this.lens(s, t);
      const far = Math.hypot(hand[0] - lx, hand[1] - ly) || 1;
      const [ux, uy] = [(hand[0] - lx) / far, (hand[1] - ly) / far];
      b.pen(boilSeed(t), (p) => p.tube([[lx + ux * 74, ly + uy * 74], [hand[0] + ux * 16, hand[1] + uy * 16]], 19, 23, { fill: "#8a5a2b" }));
      this.glass(b, t, s);
    }
    b.at(x, floor - cheer, () => b.body(out.marks), { k: K });
    const top = floor + out.at.top[1] * K - 6;
    if (now.asking) this.bubble(b, now.clock, now.asking, x, top, pop(now.waited, 0, 0.4), 999, true);
    else if (s.kind === "say") {
      const str = s.open ? lastLine(s.text) : firstLine(s.text);
      const come = pop(t, s.t0, 0.4) * (s.open ? 1 : 1 - ease(t, s.t1 - 0.18, s.t1));
      if (str) this.bubble(b, now.clock, str, x, top, come, s.open || now.waited ? 999 : Math.floor(((t - s.t0) / Math.max(0.6, s.t1 - s.t0 - 0.7)) * str.length) + 1);
    }
  }
  /** 他说的话：放在头顶那一块，不压着台上的东西。 */
  private bubble(b: Brush, clock: number, str: string, hx: number, top: number, come: number, chars: number, asking = false): void {
    const { talk } = this.place;
    const size = 22;
    const room = Math.min(this.place.tall ? 600 : 340, talk.w - 44);
    const lines = b.wrap(str, room, size, 6);
    const w = Math.max(...lines.map((l) => b.measure(l, size)), 20) + 40;
    const h = lines.length * 30 + 28;
    // 等你点头那句短，就挂在头顶的问号上面，不挪到一边去。
    const x = asking ? Math.max(talk.x, hx - w / 2) : clamp(hx - w / 2 - 20, talk.x, Math.max(talk.x, talk.x + talk.w - w));
    // 窄屏的纸就在头顶后面，说话时它已经淡下去了：气泡挨着头，不挂到老远。
    const y = asking ? top - h - 70 : this.place.tall ? top - h - 22 : Math.max(talk.y, Math.min(top - h - 16, talk.y + talk.h - h + 16));
    b.at(hx, top, () =>
      b.at(-hx, -top, () => {
        b.pen(boilSeed(clock, 8), (p) => drawBubble(p, "speech", { x, y, w, h }, asking ? [hx, y + h + 12] : [hx + 4, top + 4], clock, asking ? "#fff9db" : undefined));
        let left = chars;
        lines.forEach((l, i) => {
          b.text(l.slice(0, Math.max(0, left)), x + 20, y + 29 + i * 30, size);
          left -= l.length;
        });
      }),
      { k: come },
    );
  }
}

/** 他拿教鞭指着念的那几样。 */
const POINTS = new Set<Cls>(["look", "web", "desk", "plan", "draw", "tool"]);
const firstRow = (a: Act): number => (a.cap ? 134 : 96);
/** 行号那一列多宽。 */
const gutter = (a: Act): number => (a.rows.some((r) => r.no.length > 5) ? 170 : a.rows.some((r) => r.no) ? 56 : 12);

/** 这个镜头叫什么（进度条上的提示）。 */
export function shotName(s: Shot): string {
  switch (s.kind) {
    case "note":
      return "你说";
    case "think":
    case "idle":
      return "在想";
    case "say":
      return firstLine(plain(s.text), 24);
    case "tell":
      return "讲给你听";
    case "end":
      return s.ok ? "停下了" : "出错了";
    case "flip":
      return `${LOOKS[s.act!.cls].name} ${s.acts.length} 处`;
    default:
      return `${LOOKS[s.kind].name} ${s.act!.cap || s.act!.title}`;
  }
}
