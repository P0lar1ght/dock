// 画布上站着的一个人（会话、子代理）：告诉他在干什么（Doing），他自己演。
//
// - 第一次出现由笔一笔笔画出来（pen.tsx），画完才活过来；
// - 有事在干就一直动；闲着、睡着就停笔，隔几秒才眨眨眼、换换重心（loop.ts），不在视野里、1D 盖着时不画；
// - 鼠标过来他会看你、挥手；被拎起来会晃，放下弹一下；
// - 减少动效：只画定住的一张。
//
// 只写 canvas，不经 React 重渲染。

import { useEffect, useLayoutEffect, useRef } from "react";
import { useViewportStore } from "@xyflow/react";
import { Performer, chatter, type CastState } from "dock-core/sketch";
import type { Doing } from "../../../dock/activity";
import { useDarkTheme } from "../../../dock/prefs";
import type { Person } from "../figure";
import { addJob, dropJob, finishJob, LINGER_MS, mayDraw, reducedMotion, shouldDraw } from "../pen";
import { join, lull, now, pace, type Seat } from "./loop";
import { FRAME, Sprite, Voice } from "./sprite";

/** 站着的大人有多高（1 倍，不算头顶冒的东西）。 */
export const TALL = 208;
/** 笔把一个人画出来要多久（秒）。 */
const DRAW_IN = 1.05;

class Life {
  readonly voice = new Voice();
  readonly perf: Performer;
  readonly sprite: Sprite;
  person: Person;
  doing: Doing;
  dark = false;
  visible = true;
  held = false;
  /** 鼠标在他身上：在哪（视口坐标）。 */
  mouse: { x: number; y: number } | null = null;
  private seat: Seat | null = null;
  private clock: number;
  private last = 0;
  /** 闲着时被叫起来动到什么时候。 */
  private until = 0;
  // 笔画到几成；1 = 画完了。
  private u = 1;
  private job = 0;
  private tip: { x: number; y: number } | null = null;
  // 被拎着晃：角度、角速度、上一帧在哪。
  private angle = 0;
  private spin = 0;
  private x: number | null = null;
  private landed = -9;

  constructor(el: HTMLCanvasElement, person: Person, doing: Doing, desk: boolean) {
    this.sprite = new Sprite(el);
    this.person = person;
    this.doing = doing;
    this.perf = new Performer({ desk });
    this.clock = person.id * 0.37;
    this.perf.set(doing, now(), this.agoOf(doing));
  }

  /** 早就开始了的（刚打开画布）：直接是那时候的样子。 */
  private agoOf(d: Doing): number {
    if (reducedMotion()) return d.kind === "done" || d.kind === "error" ? 99 : 1;
    return d.since === null ? 1 : Math.min(99, Math.max(1, (Date.now() - d.since) / 1000));
  }

  enter(drawKey: string | undefined): void {
    if (drawKey && shouldDraw(drawKey)) {
      this.u = 0;
      this.job = addJob({ point: () => this.tip, el: () => this.sprite.el });
      this.tip = this.place([0, -170]);
    }
    this.seat = join(this.draw, this.stir);
  }
  leave(): void {
    this.seat?.leave();
    this.seat = null;
    if (this.job) dropJob(this.job);
    this.job = 0;
    this.u = 1;
  }
  wake(): void {
    this.seat?.wake();
  }
  set(doing: Doing): void {
    this.voice.feed(doing.said, now());
    if (doing.kind !== this.doing.kind || doing.text !== this.doing.text) this.play(doing);
    this.doing = doing;
    this.wake();
  }
  hold(on: boolean): void {
    if (on === this.held) return;
    this.held = on;
    if (!on) this.landed = now();
    this.x = null;
    this.play(this.doing);
    this.wake();
  }
  point(at: { x: number; y: number } | null): void {
    const came = !this.mouse !== !at;
    this.mouse = at;
    if (came) this.play(this.doing);
    this.wake();
  }

  /** 该演哪一件：拎着 > 有事在干 > 有人过来打招呼 > 闲着。 */
  private play(d: Doing): void {
    if (reducedMotion()) return this.perf.set(d, now(), this.agoOf(d));
    const calm = d.kind === "idle" || d.kind === "done" || d.kind === "rest" || d.kind === "nap" || d.kind === "greet";
    if (this.held) this.perf.set({ kind: "held" }, now());
    else if (this.mouse && calm) this.perf.again({ kind: "greet" }, now());
    // 招呼打完、放下之后接着原来的样子，不重新庆祝一遍。
    else if (calm && (this.perf.kind === "greet" || this.perf.kind === "held")) this.perf.set({ kind: d.kind === "done" ? "idle" : d.kind }, now());
    else this.perf.set(d, now());
  }

  private place([x, y]: readonly [number, number]): { x: number; y: number } {
    const r = this.sprite.el.getBoundingClientRect();
    return { x: r.left + ((x - FRAME.x) / FRAME.w) * r.width, y: r.top + ((y - FRAME.y) / FRAME.h) * r.height };
  }

  private stir = (): boolean => {
    if (!this.visible || this.sprite.el.closest(".sw-focus")) return false;
    this.until = now() + 1.4 + Math.random() * 1.4;
    this.wake();
    return true;
  };

  private draw = (t: number): number => {
    const dt = Math.min(0.1, Math.max(0, t - this.last));
    this.last = t;
    if (!this.visible) return Infinity;
    const el = this.sprite.el;
    // 1D 盖着：隔一会儿看看退回来没有。
    if (el.closest(".sw-focus") && this.u >= 1) return 0.4;
    const still = reducedMotion();
    const { role, look, id } = this.person;

    if (this.u < 1) {
      if (mayDraw(this.job, performance.now())) this.u = Math.min(1, this.u + dt / DRAW_IN);
      const a = this.perf.at(t);
      const tip = this.sprite.draw({ role, look, id, ...a, fromPose: undefined, fromMood: undefined, since: 9, emote: "" }, this.clock, this.dark, Math.max(0.001, this.u));
      if (tip) this.tip = this.place(tip);
      if (this.u < 1) return 0;
      const job = this.job;
      this.job = 0;
      finishJob(job);
      window.setTimeout(() => dropJob(job), LINGER_MS);
      this.until = t + 2;
      return 0;
    }

    if (!still) this.clock += dt;
    const talk = this.perf.kind === "talk" ? chatter(this.clock) * this.voice.level(t) : 0;
    const state: CastState = { role, look, id, still, ...this.perf.at(t), talk };
    if (this.mouse && !still) {
      const head = this.place([0, -165 * (look.size ?? 1)]);
      state.gaze = [Math.max(-1, Math.min(1, (this.mouse.x - head.x) / 60)), Math.max(-1, Math.min(1, (this.mouse.y - head.y) / 60))];
    }
    const swinging = !still && this.swing(t, dt);
    this.sprite.draw(state, this.clock, this.dark);
    if (still) return Infinity;
    if (swinging) return 0;
    if (this.mouse || t < this.until || !this.perf.resting(t)) return pace();
    lull();
    return Infinity;
  };

  /** 拎着走：人往后荡；放下来压扁一点再弹回来。 */
  private swing(t: number, dt: number): boolean {
    const { el } = this.sprite;
    if (this.held) {
      const x = el.getBoundingClientRect().left;
      const v = this.x === null || dt <= 0 ? 0 : (x - this.x) / dt;
      this.x = x;
      this.spin += (Math.max(-900, Math.min(900, v)) * 0.55 - this.angle * 70 - this.spin * 5) * dt;
      this.angle = Math.max(-38, Math.min(38, this.angle + this.spin * dt));
      el.style.transformOrigin = `${(-FRAME.x / FRAME.w) * 100}% ${((-FRAME.y - TALL) / FRAME.h) * 100}%`;
      el.style.transform = `rotate(${this.angle.toFixed(2)}deg)`;
      return true;
    }
    const u = (t - this.landed) / 0.5;
    if (u >= 1) {
      if (el.style.transform) el.style.transform = "";
      this.angle = this.spin = 0;
      return false;
    }
    const squash = Math.exp(-u * 5) * Math.cos(u * 15) * 0.16;
    this.angle *= Math.exp(-dt * 16);
    el.style.transformOrigin = `${(-FRAME.x / FRAME.w) * 100}% ${(-FRAME.y / FRAME.h) * 100}%`;
    el.style.transform = `rotate(${this.angle.toFixed(2)}deg) scale(${(1 + squash * 0.6).toFixed(3)}, ${(1 - squash).toFixed(3)})`;
    return true;
  }
}

/** 画布缩放分几档：清晰度按档换，不跟着捏合每帧重开一张。 */
const zoomStep = (z: number): number => Math.min(3, Math.max(0.5, 2 ** (Math.ceil(Math.log2(z) * 2) / 2)));

/**
 * 站在（left, top）的一个人：脚底中点落在这里。`height` 是大人站着的高（小孩自然矮一截）。
 * `hover` 给一块能感觉到鼠标的地方；`held` = 正被拖着走。
 */
export function Actor({ person, doing, height, left, top, drawKey, held = false, desk = true, hover = false }: { person: Person; doing: Doing; height: number; left: number; top: number; drawKey?: string; held?: boolean; desk?: boolean; hover?: boolean }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const life = useRef<Life | null>(null);
  const zoom = useViewportStore((s) => zoomStep(s.transform[2]));
  const dark = useDarkTheme();

  useLayoutEffect(() => {
    const el = canvas.current!;
    const l = new Life(el, person, doing, desk);
    life.current = l;
    l.sprite.size(height / TALL, zoom * (window.devicePixelRatio || 1));
    l.dark = dark;
    l.enter(drawKey);
    const io = new IntersectionObserver(([e]) => {
      l.visible = e.isIntersecting;
      if (l.visible) l.wake();
    });
    io.observe(el);
    return () => {
      io.disconnect();
      l.leave();
      life.current = null;
    };
    // 换了东西由下面几个 effect 接着改，不重来。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useLayoutEffect(() => {
    const l = life.current!;
    const resized = l.sprite.size(height / TALL, zoom * (window.devicePixelRatio || 1));
    if (!resized && l.dark === dark && l.person === person) return;
    l.dark = dark;
    l.person = person;
    l.wake();
  }, [height, zoom, dark, person]);
  useEffect(() => life.current!.set(doing), [doing]);
  useEffect(() => life.current!.hold(held), [held]);

  return (
    <span className="pointer-events-none absolute" style={{ left, top, width: 0, height: 0 }}>
      <canvas ref={canvas} />
      {hover && (
        <span
          className="pointer-events-auto absolute"
          style={{ left: -height * 0.24, top: -height, width: height * 0.48, height }}
          onPointerMove={(e) => life.current?.point({ x: e.clientX, y: e.clientY })}
          onPointerLeave={() => life.current?.point(null)}
        />
      )}
    </span>
  );
}
