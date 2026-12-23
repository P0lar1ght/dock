// 动画的放映机：播放头、快慢、什么时候停表，每帧把 scene.ts 画到 canvas 上。不经 React（React 只管控件和那张 Markdown 纸）。
//
// - 现场：播放头追着最新的进度走。落下了就加快，追上了停在当前镜头里演「正在做」；
// - 回放：照倍速走，能停、能拖；
// - 停表：用户按了暂停、窗口不在前台又没在放时一帧都不画。减少动效：一个镜头一张定格。

import { BOIL_FPS } from "dock-core/sketch";
import type { Person } from "../figure";
import { reducedMotion } from "../pen";
import { Brush, wantGlyphs } from "./brush";
import type { Act, Beat } from "./compile";
import { placeOf, type Place } from "./place";
import { Reel, type Shot } from "./reel";
import { LOOKS, Scene, type Now } from "./scene";

/** 画在台上、分镜表里没有的字。 */
const FIXED = `${Object.values(LOOKS).map((l) => l.name).join("")}0123456789个处次过新文件通过报错了挂测试都已经提交推送没上换到这条分支成等你点头什么也找做完取截图秒…−+/`;
/** 停着不动时（等结果、放完了）多久画一张。 */
const IDLE_FRAME = 1000 / 30;
/** 落下这么多秒以内不用追。 */
const LAG = 1.5;

export interface View {
  playing: boolean;
  /** 放到头了、也不会再长。 */
  ended: boolean;
  /** 追着现场走。 */
  follow: boolean;
  /** 正在给你看的那张纸：哪个镜头。 */
  paper: Shot | null;
  place: Place;
}

export interface Side {
  asking: string;
  output: Now["output"];
  image: Now["image"];
  kid: Now["kid"];
}

export class Player {
  readonly reel = new Reel();
  /** 播到哪（片子里的秒）。 */
  t = 0;
  speed = 1;
  /** 每画一张叫一次：进度条、时间跟着动。 */
  onFrame: () => void = () => {};

  private view: View;
  private readonly listeners = new Set<() => void>();
  private readonly scene: Scene;
  private person: Person;
  private brush: Brush | null = null;
  private side: Side = { asking: "", output: null, image: () => null, kid: () => this.person };
  private live = false;
  private startedAt = 0;
  private real = 0;
  private played = -1;
  private clock = 0;
  private waited = 0;
  private parkedAt = -1;
  private last = 0;
  private raf = 0;
  private timer = 0;
  private staged = -1;
  private readonly seen = new WeakSet<Act>();
  private readonly said = new Map<string, string>();

  constructor(person: Person) {
    const place = placeOf(1200, 700);
    this.person = person;
    this.scene = new Scene(place, person);
    this.view = { playing: true, ended: false, follow: false, paper: null, place };
    wantGlyphs(FIXED);
  }

  // ---- React 那边

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  getView = () => this.view;
  private set(next: Partial<View>): void {
    const keys = Object.keys(next) as (keyof View)[];
    if (keys.every((k) => this.view[k] === next[k])) return;
    this.view = { ...this.view, ...next };
    for (const fn of this.listeners) fn();
  }

  // ---- 接上画布

  attach(canvas: HTMLCanvasElement, box: HTMLElement): () => void {
    const ctx = canvas.getContext("2d");
    if (!ctx) return () => {};
    this.brush = new Brush(ctx);
    const size = () => {
      // offset 尺寸不受开场放大的影响。
      const [w, h] = [box.offsetWidth, box.offsetHeight];
      if (!w || !h) return;
      const res = Math.min(2, window.devicePixelRatio || 1);
      canvas.width = Math.round(w * res);
      canvas.height = Math.round(h * res);
      const place = placeOf(w, h);
      this.brush!.px = place.k * res;
      this.staged = -1;
      this.set({ place });
      this.paint();
      this.wake();
    };
    size();
    const ro = new ResizeObserver(size);
    ro.observe(box);
    const wake = () => this.wake();
    window.addEventListener("focus", wake);
    document.addEventListener("visibilitychange", wake);
    return () => {
      ro.disconnect();
      window.removeEventListener("focus", wake);
      document.removeEventListener("visibilitychange", wake);
      cancelAnimationFrame(this.raf);
      window.clearTimeout(this.timer);
      this.raf = this.timer = 0;
      this.brush = null;
    };
  }
  setDark(dark: boolean): void {
    if (!this.brush || this.brush.dark === dark) return;
    this.brush.dark = dark;
    this.paint();
  }
  setPerson(person: Person): void {
    if (person === this.person) return;
    this.person = person;
    this.staged = -1;
    this.wake();
  }
  setSide(side: Side): void {
    if (side.asking && !this.side.asking) this.waited = 0;
    this.side = side;
    this.wake();
  }

  // ---- 片子

  /** 换上最新的分镜表。第一次：在跑的从眼下这一步进去，跑完的从头放。 */
  feed(beats: Beat[], running: { startedAt: number } | null, real: number): void {
    const first = !this.reel.shots.length;
    this.live = !!running;
    this.startedAt = running?.startedAt ?? 0;
    this.real = real;
    this.reel.update(beats, this.played, this.elapsed());
    this.glyphs(beats);
    if (first && running) {
      // 才说完话：从那封信看起；跑了一阵了：从正在做的前一步看起。
      const { shots } = this.reel;
      const i = this.reel.indexAt(this.reel.limit());
      const from = shots[i - 1] && shots[i - 1].kind !== "note" ? shots[i - 1] : shots[i];
      this.t = this.elapsed() < 4000 ? 0 : (from?.t0 ?? 0);
      this.set({ follow: true, playing: true });
    }
    if (this.view.ended && this.t < this.reel.limit() - 0.05) this.set({ ended: false, playing: true });
    this.wake();
  }
  private elapsed(): number {
    return this.live ? Math.max(this.real, Date.now() - this.startedAt) : this.real;
  }
  private glyphs(beats: Beat[]): void {
    for (const b of beats) {
      if (b.act && !this.seen.has(b.act)) {
        this.seen.add(b.act);
        const { title, cap, rows, old, fresh, rest, live } = b.act;
        wantGlyphs([title, cap, ...rows.map((r) => r.no + r.text), ...old, ...fresh, ...rest, ...live].join(""));
      }
      const text = b.text + b.think.join("");
      if (this.said.get(b.key) === text) continue;
      this.said.set(b.key, text);
      wantGlyphs(text);
    }
  }

  // ---- 控件

  toggle(): void {
    if (this.view.ended) return this.replay();
    this.set({ playing: !this.view.playing, ...(this.view.playing ? { follow: false } : {}) });
    this.wake();
  }
  replay(): void {
    this.played = Math.max(this.played, this.t);
    this.t = 0;
    this.set({ playing: true, ended: false, follow: false });
    this.wake();
  }
  /** 回到正在发生的地方。 */
  catchUp(): void {
    this.t = Math.max(0, this.reel.limit() - 0.6);
    this.set({ follow: true, playing: true, ended: false });
    this.wake();
  }
  seek(t: number): void {
    this.t = Math.max(0, Math.min(this.reel.limit(), t));
    this.waited = 0;
    this.set({ follow: false, ended: false });
    this.paint();
    this.wake();
  }
  /** 前 / 后一个镜头；正在镜头中间往回按，先回到这个镜头的开头。 */
  step(by: 1 | -1): void {
    const i = this.reel.indexAt(this.t);
    const s = this.reel.shots[i];
    if (!s) return;
    if (by > 0) this.seek(this.reel.shots[i + 1]?.t0 ?? this.reel.limit());
    else this.seek(this.t - s.t0 > 0.8 ? s.t0 : (this.reel.shots[i - 1]?.t0 ?? 0));
  }

  // ---- 每一帧

  private wake(): void {
    if (!this.brush || this.raf) return;
    window.clearTimeout(this.timer);
    this.timer = 0;
    this.last = performance.now();
    this.raf = requestAnimationFrame(this.frame);
  }
  private frame = (at: number): void => {
    this.raf = 0;
    if (!this.brush) return;
    const dt = Math.max(0, Math.min(0.1, (at - this.last) / 1000));
    this.last = at;
    const limit = this.reel.limit();
    const { playing, follow } = this.view;
    if (playing) {
      this.clock += dt;
      const lag = limit - this.t;
      const rate = follow ? (lag > LAG ? Math.min(4, 1 + (lag - LAG) / 3) : 1) : this.speed;
      this.t = Math.min(limit, this.t + dt * rate);
    }
    this.played = Math.max(this.played, this.t);
    const parked = this.t >= limit - 1e-4;
    const here = parked ? this.reel.indexAt(this.t) : -1;
    if (here !== this.parkedAt) this.waited = 0;
    this.parkedAt = here;
    if (parked && playing) this.waited += dt;
    if (parked && this.live && playing && !follow) this.set({ follow: true });
    if (parked && !this.live && !this.view.ended && playing) this.set({ ended: true, follow: false });
    this.paint();

    if (!playing) return;
    // 放完了、窗口又不在前台：歇着，回来再动。
    if (this.view.ended && (!document.hasFocus() || reducedMotion())) return;
    if (document.hidden) return;
    if (!parked && !reducedMotion()) this.raf = requestAnimationFrame(this.frame);
    else this.timer = window.setTimeout(() => (this.raf ||= requestAnimationFrame(this.frame)), reducedMotion() ? 1000 / BOIL_FPS : IDLE_FRAME);
  };

  private paint(): void {
    const { brush: b, reel } = this;
    if (!b || !reel.shots.length) return;
    if (this.staged !== reel.version) {
      this.scene.stage(this.view.place, this.person, reel);
      this.staged = reel.version;
    }
    reel.real = this.elapsed();
    const s = reel.at(this.t)!;
    const still = reducedMotion();
    // 定格：每个镜头只看它摆好了的那一张。
    const t = still ? (s.open ? s.t0 + s.hold : Math.max(this.t, s.t1 - 0.45)) : this.t;
    const now: Now = { ...this.side, clock: still ? 1 : this.clock, waited: still ? (this.waited ? 1 : 0) : this.waited, asking: s.open ? this.side.asking : "" };
    const { ctx } = b;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, ctx.canvas.width, ctx.canvas.height);
    ctx.setTransform(b.px, 0, 0, b.px, 0, 0);
    this.scene.draw(b, reel, t, now);
    this.set({ paper: (s.kind === "tell" || s.kind === "end") && this.t > s.t0 + 0.3 ? s : null });
    this.onFrame();
  }
}
