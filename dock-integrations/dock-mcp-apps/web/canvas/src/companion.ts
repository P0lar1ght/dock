// 板边的小搭档：Dock 自己。Agent 在想，他就托着腮想；在查，就拿放大镜；写参数时走到要画的地方落笔；
// 等你点头时朝你挥手；干完了欢呼一下，走人。位置用屏幕坐标：他站在板前面，不跟着板缩放。

import { Performer, clamp, isActivity, noise, type Activity, type ActivityKind, type CastState } from "dock-core/sketch";
import { drawHost, grip, HAND, PEN } from "./host.ts";
import { drawBubbleOn, gazeTo } from "./stage.ts";
import type { Pt as Point } from "./motion.ts";

export type { Activity, ActivityKind };

/** 说的话画在气泡里：想的是云朵，说的、跑的是对话框；没写的不画。 */
const STYLE: Partial<Record<ActivityKind, "speech" | "thought">> = {
  think: "thought", write: "thought", read: "thought", search: "thought", browse: "thought", recall: "thought", plan: "thought",
  run: "speech", talk: "speech", wait: "speech", error: "speech", oops: "speech", delegate: "speech",
};
/** 这些演一会儿就走。 */
const LINGER: Partial<Record<ActivityKind, number>> = { done: 2.6, error: 4 };
/** 宿主说的「没事」：不用站出来。 */
const AWAY = new Set<ActivityKind>(["idle", "rest", "nap"]);

export interface CompanionView { width: number; height: number; /** 底下 / 右边被界面挡住的。 */ bottom: number; right: number; still?: boolean }

export class Companion {
  private now: Activity | null = null;
  private since = 0;
  private readonly perf = new Performer();
  private pen: Point | null = null;
  private pos: Point | null = null;
  private vel: Point = { x: 0, y: 0 };
  private phase = 0;
  private face = -1;
  private clock = 0;

  /** 宿主送来的：认不得的事（宿主比画布新）、没事干，都当他不在。 */
  set(given: Activity | null): void {
    const a = given && isActivity(given.kind) && !AWAY.has(given.kind) ? given : null;
    if (a) this.perf.set(a, this.clock);
    if (a?.kind !== this.now?.kind) this.since = this.clock;
    this.now = a;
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
    const style = STYLE[kind];
    const speed = Math.hypot(this.vel.x, this.vel.y) / k;
    const dir = this.face >= 0 ? 1 : -1;
    const head: Point = { x: this.pos.x, y: this.pos.y - 160 * k };
    const act = this.perf.at(this.clock);
    const state: CastState = {
      role: "host", id: 3, still: view.still, flip: dir < 0, ...act,
      // 头上顶着想的那句话时，不再冒省略号。
      ...(style === "thought" && this.now?.text ? { emote: "" } : {}),
      gaze: gazeTo(head, this.pen ?? mouse, this.clock, 3),
      talk: kind === "talk" ? clamp(0.4 + noise(this.clock * 8, 2) * 0.7) : 0,
    };
    let tip: Point | null = null;
    if (this.pen) {
      // 笔尖在纸上来回写：还不知道画成什么样，先写写画画。
      tip = { x: this.pen.x + Math.sin(this.clock * 7) * 13 * k + noise(this.clock * 3, 4) * 9 * k, y: this.pen.y + Math.sin(this.clock * 4.3) * 8 * k };
      const far = Math.hypot(tip.x - this.pos.x, tip.y - (this.pos.y - 156 * k));
      if (far < 150 * k) {
        state.reach = grip([(tip.x - this.pos.x) / k, (tip.y - this.pos.y) / k], dir);
      } else tip = null;
      Object.assign(state, { pose: "write", mood: "happy", emote: "", since: 9 } satisfies Partial<CastState>);
      delete state.hold;
      delete state.fromPose;
    }
    if (speed > 60 && !tip) {
      state.pose = speed > 520 ? "run" : "stand";
      state.since = 9;
      state.emote = "";
      state.hold = null;
      delete state.fromPose;
      if (state.pose === "stand") state.walk = { phase: this.phase, amount: clamp((speed - 40) / 160) };
    }
    const at = drawHost(ctx, { x: this.pos.x, y: this.pos.y, k, dir: (0.55 + 0.45 * Math.min(1, Math.abs(this.face))) * dir, state, tip, floor: view.height - view.bottom - 16, alpha: 1 }, this.clock, view.still, dark);
    const text = this.now?.text?.trim();
    if (style && text && !this.pen && speed < 40) {
      const box = { x: 8, y: 8, width: view.width - 16, height: view.height - 16 };
      drawBubbleOn(ctx, { style, text, u: 1, size: clamp(15 * (k / 0.75), 13, 16) }, { ...at, hand: at.mouth }, box, this.clock, [], 1, view.still);
    }
  }
}
