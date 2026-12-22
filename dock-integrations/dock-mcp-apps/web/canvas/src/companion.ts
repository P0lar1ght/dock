// 板边的小搭档：Dock 自己。Agent 在想，他就托着腮想；在查，就拿放大镜；写参数时走到要画的地方落笔；
// 等你点头时朝你挥手；干完了欢呼一下，走人。位置用屏幕坐标：他站在板前面，不跟着板缩放。

import { clamp, noise, type CastState, type Mood, type PoseName} from "dock-core/sketch";
import { drawHost, grip, HAND, PEN } from "./host.ts";
import { drawBubbleOn, gazeTo } from "./stage.ts";
import type { Pt as Point } from "./motion.ts";

export type ActivityKind = "think" | "write" | "read" | "search" | "run" | "browse" | "draw" | "talk" | "wait" | "done" | "error";
/** Agent 此刻在干什么；`text` 是一小句（正在想的话、正在跑的命令）。 */
export interface Activity { kind: ActivityKind; text?: string }

const ACT: Record<ActivityKind, { pose: PoseName; mood: Mood; emote?: string; style?: "speech" | "thought" }> = {
  think: { pose: "think", mood: "thinking", style: "thought" },
  write: { pose: "type", mood: "calm", style: "thought" },
  read: { pose: "read", mood: "curious", emote: "", style: "thought" },
  search: { pose: "search", mood: "curious", emote: "", style: "thought" },
  run: { pose: "type", mood: "determined", emote: "", style: "speech" },
  browse: { pose: "look", mood: "curious", emote: "", style: "thought" },
  draw: { pose: "write", mood: "happy" },
  talk: { pose: "explain", mood: "happy", emote: "", style: "speech" },
  wait: { pose: "wave", mood: "curious", emote: "?", style: "speech" },
  done: { pose: "cheer", mood: "joy", emote: "sparkle" },
  error: { pose: "facepalm", mood: "worried", emote: "sweat", style: "speech" },
};
/** 这些演一会儿就走。 */
const LINGER: Partial<Record<ActivityKind, number>> = { done: 2.6, error: 4 };

export interface CompanionView { width: number; height: number; /** 底下 / 右边被界面挡住的。 */ bottom: number; right: number; still?: boolean }

export class Companion {
  private now: Activity | null = null;
  private since = 0;
  private before: ActivityKind | null = null;
  private pen: Point | null = null;
  private pos: Point | null = null;
  private vel: Point = { x: 0, y: 0 };
  private phase = 0;
  private face = -1;
  private clock = 0;

  set(a: Activity | null): void {
    if (a?.kind === this.now?.kind) {
      if (a && this.now) this.now = a;
      return;
    }
    this.before = this.now?.kind ?? null;
    this.now = a;
    this.since = this.clock;
  }
  /** 正在画的地方（屏幕坐标）；null = 没在画。 */
  drawAt(p: Point | null): void {
    this.pen = p;
  }
  get kind(): ActivityKind | null {
    return this.now?.kind ?? null;
  }
  get here(): boolean {
    return this.now !== null || this.pen !== null || this.pos !== null;
  }
  /** 还在走动 / 刚换姿势：要满帧画。 */
  get lively(): boolean {
    return this.pen !== null || Math.hypot(this.vel.x, this.vel.y) > 4 || this.clock - this.since < 1;
  }
  get tip(): Point | null {
    return this.pen;
  }

  step(dt: number, view: CompanionView): void {
    this.clock += dt;
    if (!this.here) return;
    const linger = this.now && LINGER[this.now.kind];
    if (linger && this.clock - this.since > linger) this.set(null);
    const k = this.scale(view);
    const home: Point = { x: view.width - view.right - 74 * k, y: view.height - view.bottom - 16 };
    const out: Point = { x: view.width + 110 * k, y: home.y };
    this.pos ??= { ...out };
    let goal = this.now ? home : out;
    let to = -1;
    if (this.pen) {
      const dir = this.pen.x < 95 * k ? -1 : 1;
      goal = { x: this.pen.x - (HAND[0] + PEN[0]) * k * dir, y: Math.min(view.height + 40 * k, this.pen.y - (HAND[1] + PEN[1]) * k) };
      to = dir;
    }
    const stiff = this.pen ? 70 : 34;
    const c = 2 * Math.sqrt(stiff);
    for (let left = Math.min(dt, 0.1); left > 0; left -= 1 / 60) {
      const h = Math.min(left, 1 / 60);
      this.vel.x += ((goal.x - this.pos.x) * stiff - this.vel.x * c) * h;
      this.vel.y += ((goal.y - this.pos.y) * stiff - this.vel.y * c) * h;
      this.pos.x += this.vel.x * h;
      this.pos.y += this.vel.y * h;
    }
    const speed = Math.hypot(this.vel.x, this.vel.y) / k;
    this.phase += (speed * dt * Math.PI * 2) / 105;
    if (!this.pen && speed > 50) to = Math.sign(this.vel.x) || to;
    this.face += clamp(to - this.face, -10 * dt, 10 * dt);
    if (!this.now && !this.pen && this.pos.x > view.width + 90 * k) this.pos = null;
  }

  private scale(view: CompanionView): number {
    return clamp(Math.min(view.height * 0.24, view.width * 0.2), 84, 190) / 200;
  }

  draw(ctx: CanvasRenderingContext2D, view: CompanionView, mouse: Point | null, dark = false): void {
    if (!this.pos) return;
    const k = this.scale(view);
    const kind = this.pen ? "draw" : (this.now?.kind ?? "done");
    const a = ACT[kind];
    const speed = Math.hypot(this.vel.x, this.vel.y) / k;
    const dir = this.face >= 0 ? 1 : -1;
    const head: Point = { x: this.pos.x, y: this.pos.y - 160 * k };
    const last = this.before ? ACT[this.before] : null;
    const state: CastState = {
      role: "host", id: 3, pose: a.pose, mood: a.mood, since: this.clock - this.since, emote: a.style === "thought" && this.now?.text ? "" : a.emote, flip: dir < 0, hold: null, still: view.still,
      fromPose: last?.pose ?? "stand", fromMood: last?.mood,
      gaze: gazeTo(head, this.pen ?? mouse, this.clock, 3),
      talk: kind === "talk" ? clamp(0.4 + noise(this.clock * 8, 2) * 0.7) : 0,
    };
    if (a.pose === "read" || a.pose === "search") delete state.hold;
    let tip: Point | null = null;
    if (this.pen) {
      // 笔尖在纸上来回写：还不知道画成什么样，先写写画画。
      tip = { x: this.pen.x + Math.sin(this.clock * 7) * 13 * k + noise(this.clock * 3, 4) * 9 * k, y: this.pen.y + Math.sin(this.clock * 4.3) * 8 * k };
      const far = Math.hypot(tip.x - this.pos.x, tip.y - (this.pos.y - 156 * k));
      if (far < 150 * k) {
        state.reach = grip([(tip.x - this.pos.x) / k, (tip.y - this.pos.y) / k], dir);
      } else tip = null;
      state.since = 9;
      delete state.fromPose;
    }
    if (speed > 60 && !tip) {
      state.pose = speed > 520 ? "run" : "stand";
      state.since = 9;
      state.emote = "";
      delete state.fromPose;
      if (state.pose === "stand") state.walk = { phase: this.phase, amount: clamp((speed - 40) / 160) };
    }
    const at = drawHost(ctx, { x: this.pos.x, y: this.pos.y, k, dir: (0.55 + 0.45 * Math.min(1, Math.abs(this.face))) * dir, state, tip, floor: view.height - view.bottom - 16, alpha: 1 }, this.clock, view.still, dark);
    const text = this.now?.text?.trim();
    if (a.style && text && !this.pen && speed < 40) {
      const box = { x: 8, y: 8, width: view.width - 16, height: view.height - 16 };
      drawBubbleOn(ctx, { style: a.style, text, u: 1, size: clamp(15 * (k / 0.75), 13, 16) }, { ...at, hand: at.mouth }, box, this.clock, [], 1, view.still);
    }
  }
}
