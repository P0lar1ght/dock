// 画板上的舞台层：盖在编辑器的静态画布上面、交互层下面。
//
// - 放讲解时画那一刻的演出（show.ts）；
// - 平时板上有人物、物件、场景，或者小搭档在场时，由它画整块板，人一直活着；选中、拖动、改字仍归编辑器；
// - 都没有时它不出现，编辑器照原样画。

import { Companion, type Activity } from "./companion.ts";
import { fontsChanged, night } from "./shapes.ts";
import type { Pause, Show } from "./show.ts";
import { drawStage, ImageBank } from "./stage.ts";
import { actorOf, backdropOf, propOf, type Cam, type El, type Frame } from "./timeline.ts";
import type { Pt } from "./motion.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
export interface StageHost {
  elements(): readonly El[];
  appState(): Record<string, any>;
  files(): Record<string, any>;
}
/** 没动静时一秒画几次：线条的抖动本来就只有这么快。 */
const CALM_MS = 1000 / 12;
/** 板上没有活的东西时，隔这么久看一眼。 */
const IDLE_MS = 300;

export const camOf = (s: Record<string, any>): Cam => {
  const z = typeof s.zoom?.value === "number" ? s.zoom.value : 1;
  return { cx: s.width / (2 * z) - (s.scrollX ?? 0), cy: s.height / (2 * z) - (s.scrollY ?? 0), zoom: z };
};

const alive = (e: El) => !e.isDeleted && (!!actorOf(e) || !!propOf(e) || !!backdropOf(e));

export class StageView {
  readonly images = new ImageBank(() => (this.key = ""));
  readonly companion = new Companion();
  private readonly host: StageHost;
  private readonly canvas = document.createElement("canvas");
  private readonly ctx: CanvasRenderingContext2D;
  private root: HTMLElement | null = null;
  private frame = 0;
  private timer = 0;
  private key = "";
  private drawnAt = 0;
  private last = 0;
  private shown = false;
  private playing: { show: Show; t: number; free: boolean; pause?: Pause } | null = null;
  private mouse: { p: Pt; at: number } | null = null;
  /** 正在画的地方（画布坐标）。 */
  private pen: Pt | null = null;
  private readonly calm = window.matchMedia("(prefers-reduced-motion: reduce)");
  /** 界面占掉的边（播放条、帮助按钮）。 */
  inset = { bottom: 0, right: 0 };

  constructor(host: StageHost) {
    this.host = host;
    this.ctx = this.canvas.getContext("2d")!;
    this.canvas.className = "excalidraw__canvas dock-stage";
    Object.assign(this.canvas.style, { position: "absolute", inset: "0", pointerEvents: "none", display: "none" });
    document.fonts.addEventListener("loadingdone", this.onFonts);
  }

  private readonly onFonts = () => {
    fontsChanged();
    this.key = "";
  };
  private readonly onMouse = (ev: PointerEvent) => {
    const r = this.canvas.getBoundingClientRect();
    if (r.width) this.mouse = { p: { x: ev.clientX - r.left, y: ev.clientY - r.top }, at: performance.now() };
  };

  attach(root: HTMLElement): void {
    this.root = root;
    root.addEventListener("pointermove", this.onMouse, { passive: true });
    this.wake();
  }
  dispose(): void {
    this.root?.removeEventListener("pointermove", this.onMouse);
    document.fonts.removeEventListener("loadingdone", this.onFonts);
    window.cancelAnimationFrame(this.frame);
    window.clearTimeout(this.timer);
    this.canvas.remove();
    this.root = null;
  }

  activity(a: Activity | null): void {
    this.companion.set(a);
    this.wake();
  }
  drawAt(p: Pt | null): void {
    this.pen = p;
    if (p) this.wake();
    else this.companion.drawAt(null);
  }

  /** 放这一刻。`free` = 用户自己挪了视图：跟着编辑器的视图，主持不出场。 */
  present(show: Show, t: number, free: boolean, pause?: Pause): Frame {
    this.playing = { show, t, free, pause };
    this.show(true);
    return this.paintShow();
  }
  /** 回到平时看板。 */
  release(): void {
    this.playing = null;
    this.key = "";
    this.wake();
  }
  /** 某一刻的小图（拖进度条时的预览）。 */
  thumb(show: Show, t: number, into: HTMLCanvasElement): void {
    const c = into.getContext("2d")!;
    c.setTransform(into.width / show.view.width, 0, 0, into.height / show.view.height, 0, 0);
    c.globalAlpha = 1;
    show.draw(c, t);
  }

  /** 有动静了：马上开始画。 */
  wake(): void {
    window.clearTimeout(this.timer);
    if (!this.frame && this.root) this.frame = window.requestAnimationFrame(this.loop);
  }

  private readonly loop = (now: number) => {
    this.frame = 0;
    if (!this.root) return;
    const dt = Math.min(0.1, (now - this.last) / 1000);
    this.last = now;
    const s = this.host.appState();
    if (this.playing) {
      // 播放时由播放器逐帧叫 present；这里只管停着时用户挪视图、改窗口大小。
      if (this.playing.free && this.stateKey(s) !== this.key) this.paintShow();
      this.frame = window.requestAnimationFrame(this.loop);
      return;
    }
    const els = this.host.elements();
    const cam = camOf(s);
    if (this.pen) this.companion.drawAt({ x: (this.pen.x - cam.cx) * cam.zoom + s.width / 2, y: (this.pen.y - cam.cy) * cam.zoom + s.height / 2 });
    const view = { ...this.room(s.width ?? 0, s.height ?? 0), still: this.calm.matches };
    this.companion.step(dt, view);
    const active = view.width > 0 && (this.companion.here || els.some(alive));
    this.show(active);
    if (!active) {
      this.timer = window.setTimeout(() => this.wake(), IDLE_MS);
      return;
    }
    let sum = 0;
    for (const e of els) sum = (sum * 31 + (e.versionNonce ?? 0) + (e.version ?? 0)) | 0;
    const key = `${this.stateKey(s)}|${sum}`;
    if (key !== this.key || this.companion.lively || now - this.drawnAt >= (this.calm.matches ? 400 : CALM_MS)) {
      if (key !== this.key) this.images.add(this.host.files());
      this.key = key;
      this.drawnAt = now;
      this.paintBoard(els, s, cam, now);
    }
    this.frame = window.requestAnimationFrame(this.loop);
  };

  /** 小搭档能站的地方：窄窗口底下有一条工具栏，站它上面。 */
  private room(width: number, height: number) {
    return { width, height, right: this.inset.right, bottom: this.inset.bottom + (this.root?.querySelector(".App-bottom-bar") ? 72 : 0) };
  }

  private stateKey(s: Record<string, any>): string {
    return `${s.scrollX}|${s.scrollY}|${s.zoom?.value}|${s.width}|${s.height}|${s.theme}|${s.viewBackgroundColor}|${s.gridModeEnabled}|${s.editingTextElement?.id}`;
  }

  private show(on: boolean): void {
    const wrap = this.root?.querySelector<HTMLElement>(".excalidraw__canvas.static")?.parentElement;
    // 编辑器重挂过它的画布：跟过去。
    if (wrap && this.canvas.parentElement !== wrap) wrap.appendChild(this.canvas);
    if (on === this.shown) return;
    this.shown = on;
    this.canvas.style.display = on ? "" : "none";
  }

  /** 画布对上当前大小；返回清晰度倍数。 */
  private fit(w: number, h: number): number {
    const k = Math.min(2, window.devicePixelRatio || 1);
    const [cw, ch] = [Math.round(w * k), Math.round(h * k)];
    if (this.canvas.width !== cw || this.canvas.height !== ch) {
      this.canvas.width = cw;
      this.canvas.height = ch;
      this.canvas.style.width = `${w}px`;
      this.canvas.style.height = `${h}px`;
    }
    this.ctx.setTransform(k, 0, 0, k, 0, 0);
    this.ctx.globalAlpha = 1;
    return k;
  }

  private paintShow(): Frame {
    const { show, t, free, pause } = this.playing!;
    const s = this.host.appState();
    this.key = this.stateKey(s);
    this.fit(show.view.width, show.view.height);
    return show.draw(this.ctx, t, free ? camOf(s) : undefined, pause);
  }

  private paintBoard(els: readonly El[], s: Record<string, any>, cam: Cam, now: number): void {
    const [W, H] = [s.width, s.height];
    this.fit(W, H);
    const ctx = this.ctx;
    const dark = s.theme === "dark";
    const paper = s.viewBackgroundColor && s.viewBackgroundColor !== "transparent" ? s.viewBackgroundColor : "#ffffff";
    ctx.fillStyle = dark ? night(paper) : paper;
    ctx.fillRect(0, 0, W, H);
    if (s.gridModeEnabled) grid(ctx, cam, W, H, s.gridSize ?? 20, s.gridStep ?? 5, dark);
    const mouse = this.mouse && now - this.mouse.at < 5000 ? this.mouse.p : null;
    const tip = this.companion.tip ?? mouse;
    drawStage(ctx, {
      width: W, height: H, cam, clock: now / 1000, elements: els, images: this.images, dark, still: this.calm.matches, loop: true,
      look: tip ? { x: (tip.x - W / 2) / cam.zoom + cam.cx, y: (tip.y - H / 2) / cam.zoom + cam.cy } : null,
      ...(s.editingTextElement ? { skip: new Set([s.editingTextElement.id]) } : {}),
    });
    this.companion.draw(ctx, { ...this.room(W, H), still: this.calm.matches }, mouse, dark);
  }
}

function grid(ctx: CanvasRenderingContext2D, cam: Cam, W: number, H: number, size: number, step: number, dark = false): void {
  let g = size;
  while (g * cam.zoom < 9) g *= step;
  const [x0, y0] = [cam.cx - W / 2 / cam.zoom, cam.cy - H / 2 / cam.zoom];
  ctx.lineWidth = 1;
  for (const [n, a, len] of [[W, x0, H], [H, y0, W]] as const) {
    for (let i = Math.ceil(a / g); (i * g - a) * cam.zoom < n; i++) {
      const p = Math.round((i * g - a) * cam.zoom) + 0.5;
      ctx.strokeStyle = dark ? (i % step ? "#1c1c1e" : "#28282b") : i % step ? "#f1f3f5" : "#e3e6ea";
      ctx.beginPath();
      if (n === W && a === x0) {
        ctx.moveTo(p, 0);
        ctx.lineTo(p, len);
      } else {
        ctx.moveTo(0, p);
        ctx.lineTo(len, p);
      }
      ctx.stroke();
    }
  }
}
