// 一场演出：时间轴 + 镜头 + 主持 + 字幕，凑成某一刻的完整画面。播放器每帧叫它一次，导出视频逐帧叫它。

import { Host, drawHost } from "./host.ts";
import { drawBubbleOn, drawStage, isPicture, viewRect, wrapText, type Body, type ImageBank } from "./stage.ts";
import { measure, night } from "./shapes.ts";
import { isNightPlace } from "./actors.ts";
import { minJerk } from "./motion.ts";
import { actorOf, boxOf, cameraAt, resolveCamera, transitionAt, type Cam, type CamSeg, type El, type Frame, type Timeline, type Viewport } from "./timeline.ts";

export interface ShowOptions {
  background: string;
  dark?: boolean;
  /** 主持在不在场。 */
  host?: boolean;
  /** 字幕画在画面里（导出）；播放时字幕是界面上的字，不在这画。 */
  caption?: boolean;
  still?: boolean;
  /** 纸面：点阵底纹。 */
  paper?: boolean;
  /** 起始镜头（播放时从用户现在看的地方开始）。 */
  from?: Cam;
  /** 镜头一直停在这儿（板上直接画东西时，不动用户的视图）。 */
  hold?: Cam;
  skip?: (e: El) => boolean;
  mapElements?: (els: El[]) => El[];
  /** 后面还没写完：主持不谢幕。 */
  open?: boolean;
}
/** 画面停着、人还活着：累计停了多久（呼吸眨眼按它接着走）；`idle` = 这会儿在等下文、等了多久；`thought` = 正在琢磨什么。 */
export interface Pause { drift: number; idle?: number; thought?: string | null }

export class Show {
  readonly segs: CamSeg[];
  private host: Host | null;
  readonly tl: Timeline;
  readonly view: Viewport;
  private images: ImageBank;
  private opt: ShowOptions;
  constructor(tl: Timeline, view: Viewport, images: ImageBank, opt: ShowOptions) {
    this.tl = tl;
    this.view = view;
    this.images = images;
    this.opt = opt.dark ? { ...opt, background: night(opt.background) } : opt;
    this.segs = opt.hold ? [{ t0: -Infinity, t1: -Infinity, from: opt.hold, to: opt.hold }] : resolveCamera(tl, view, opt.from);
    this.host = opt.host === false ? null : new Host(tl, this.segs, view, opt.open);
  }

  /** 接着另一份演出往下演（时间轴变长了、句子变长了）：主持从原地走过来。 */
  follow(prev: Show, t: number, clock = t): void {
    if (this.host && prev.host) this.host.follow(prev.host, t, clock);
  }

  cam(t: number): Cam {
    return cameraAt(this.segs, t);
  }

  /** 画 `t` 这一刻。`cam` 给了就用它（用户自己挪了视图：主持退场，只看板）。 */
  draw(ctx: CanvasRenderingContext2D, t: number, cam?: Cam, pause?: Pause): Frame {
    const idle = pause?.idle ?? 0;
    const clock = t + (pause?.drift ?? 0);
    const { width: W, height: H } = this.view;
    const frame = this.tl.frameAt(t);
    if (this.opt.mapElements) frame.elements = this.opt.mapElements(frame.elements);
    const look = this.look(frame, t);
    const change = cam ? null : transitionAt(this.segs, t);
    const h = cam ? null : (this.host?.at(t, clock, look ? this.screen(look, t) : null, idle) ?? null);
    const host = () => h && drawHost(ctx, h, clock, this.opt.still, this.nightAt(t));
    // 翻页时他一直在最前面。
    const tucked = !!h?.behind && !change;
    const board = (c: Cam) => {
      // 镜头在哪一场里，就只画那一场（和场外的板）。
      const place = this.tl.scenes.length ? this.placeOf(c) : null;
      const elements = place ? frame.elements.filter((e) => (this.tl.homeOf(e.id) ?? place) === place) : frame.elements;
      ctx.fillStyle = this.opt.background;
      ctx.fillRect(0, 0, W, H);
      if (this.opt.paper) dots(ctx, c, W, H, this.opt.dark);
      return drawStage(ctx, {
        width: W, height: H, cam: c, clock, now: t, elements, live: frame.live, cues: frame.cues, speaking: frame.speaking, images: this.images, dark: this.opt.dark, still: this.opt.still, look, bleed: !!place, placed: this.tl.placed, ...(tucked ? { behind: host } : {}),
        ...(this.opt.skip ? { skip: new Set(frame.elements.filter(this.opt.skip).map((e) => e.id)) } : {}),
      });
    };
    if (change) transition(ctx, change, W, H, board, this.opt.background);
    else board(cam ?? this.cam(t));
    if (h && !tucked) {
      const at = host();
      if (at) {
        const said = pause?.thought?.trim();
        if (said && idle > 0.5) drawBubbleOn(ctx, { style: "thought", text: said, u: Math.min(1, (idle - 0.5) / 0.3), size: Math.max(14, Math.min(24, 15 * h.k)) }, { ...at, hand: at.mouth }, { x: 12, y: 12, width: W - 24, height: H - 24 }, clock, [], 1, this.opt.still);
      }
    }
    if (this.opt.caption && !inBubble(this.tl, frame)) drawCaption(ctx, frame.caption, W, H);
    return frame;
  }

  /** 此刻演到哪一场的布景。 */
  private sceneAt(t: number): string | null {
    let hit: string | null = null;
    for (const s of this.tl.scenes) if (s.t <= t) hit = s.scene.backdrop ?? null;
    return hit;
  }

  /** 主持站的地方底是不是黑的：在布景里看布景，不在就看主题。 */
  private nightAt(t: number): boolean {
    const place = this.sceneAt(t);
    return isPicture(place) ? isNightPlace(place) : !!this.opt.dark;
  }

  private placeOf(c: Cam): string | null {
    for (const { scene: r } of this.tl.scenes) if (c.cx >= r.x && c.cx <= r.x + r.width && c.cy >= r.y && c.cy <= r.y + r.height) return r.id;
    return null;
  }

  private screen(p: { x: number; y: number }, t: number) {
    const c = this.cam(t);
    return { x: (p.x - c.cx) * c.zoom + this.view.width / 2, y: (p.y - c.cy) * c.zoom + this.view.height / 2 };
  }

  /** 大家此刻看哪：正在画的 > 正被指 / 飞过的 > 正在说话的人。 */
  private look(frame: Frame, t: number): { x: number; y: number } | null {
    const pen = this.host?.attention(t) ?? null;
    if (pen) return pen;
    for (const c of frame.cues) {
      if (c.target) return c.target;
      if (c.paths?.[0]?.length) {
        const p = c.paths[0];
        const k = Math.min(p.length - 1, Math.floor(minJerk(c.p) * (p.length - 1)));
        const q = p[k];
        const n = p[Math.min(p.length - 1, k + 1)];
        const f = minJerk(c.p) * (p.length - 1) - k;
        return { x: q.x + (n.x - q.x) * f, y: q.y + (n.y - q.y) * f };
      }
    }
    if (frame.speaking?.who) {
      const e = frame.elements.find((x) => x.id === frame.speaking!.who);
      if (e) {
        const b = boxOf(e);
        return { x: b.x + b.width / 2, y: b.y + b.height * (actorOf(e) ? 0.3 : 0.5) };
      }
    }
    return null;
  }
}

/** 这句话在说话人的气泡里（不用出字幕）。他说到一半退场了，剩下的半句改走字幕；人在别的场景里，气泡在镜头外，也走字幕。 */
export function inBubble(tl: Timeline, frame: Frame): boolean {
  const h = tl.hosts[frame.step];
  if (!h?.who) return false;
  const here = tl.scenes.filter((s) => s.t <= tl.steps[frame.step].start).at(-1)?.scene;
  const inside = (b: { x: number; y: number; width: number; height: number }) => {
    const [x, y] = [b.x + b.width / 2, b.y + b.height / 2];
    return !here || (x >= here.x && x <= here.x + here.width && y >= here.y && y <= here.y + here.height);
  };
  const on = (f: Frame) => f.elements.some((e) => e.id === h.who && !e.isDeleted && inside(boxOf(e)));
  return on(frame) || on(tl.frameAt(h.t1 - 0.01));
}

function dots(ctx: CanvasRenderingContext2D, cam: Cam, W: number, H: number, dark = false): void {
  const v = viewRect({ width: W, height: H, cam });
  let gap = 40;
  while (gap * cam.zoom < 26) gap *= 2;
  ctx.fillStyle = dark ? "rgba(255, 255, 255, 0.09)" : "rgba(90, 84, 70, 0.13)";
  const r = Math.max(0.9, 1.35 * Math.min(1.4, cam.zoom));
  for (let x = Math.ceil(v.x / gap) * gap; x < v.x + v.width; x += gap)
    for (let y = Math.ceil(v.y / gap) * gap; y < v.y + v.height; y += gap) {
      ctx.fillRect((x - v.x) * cam.zoom - r / 2, (y - v.y) * cam.zoom - r / 2, r, r);
    }
}

type Change = NonNullable<ReturnType<typeof transitionAt>>;
function transition(ctx: CanvasRenderingContext2D, c: Change, W: number, H: number, board: (cam: Cam) => Map<string, Body>, paper: string): void {
  const u = minJerk(c.u);
  const at = (cam: Cam, draw: () => void) => {
    ctx.save();
    draw();
    board(cam);
    ctx.restore();
  };
  if (c.how === "wipe") {
    board(c.from);
    at(c.to, () => {
      ctx.beginPath();
      const x = -80 + (W + 160) * u;
      ctx.moveTo(-10, -10);
      ctx.lineTo(x, -10);
      for (let y = -10; y <= H + 10; y += 24) ctx.lineTo(x + Math.sin(y * 0.021 + 1) * 26 + Math.sin(y * 0.06) * 9, y);
      ctx.lineTo(-10, H + 10);
      ctx.closePath();
      ctx.clip();
    });
    return;
  }
  if (c.how === "pan") {
    // 镜头横移：两张板并排推过去，中间一道缝。
    const [dx, dy] = Math.abs(c.to.cx - c.from.cx) >= Math.abs(c.to.cy - c.from.cy) ? [Math.sign(c.to.cx - c.from.cx) || 1, 0] : [0, Math.sign(c.to.cy - c.from.cy) || 1];
    const gap = 14;
    ctx.fillStyle = "#1e1e1e";
    ctx.fillRect(0, 0, W, H);
    for (const [cam, k] of [[c.from, -u], [c.to, 1 - u]] as const) {
      ctx.save();
      ctx.translate(dx * k * (W + gap), dy * k * (H + gap));
      ctx.beginPath();
      ctx.rect(0, 0, W, H);
      ctx.clip();
      board(cam);
      ctx.restore();
    }
    return;
  }
  if (c.how === "iris") {
    const half = c.u < 0.5;
    const k = minJerk(half ? 1 - c.u * 2 : c.u * 2 - 1);
    ctx.fillStyle = "#1e1e1e";
    ctx.fillRect(0, 0, W, H);
    at(half ? c.from : c.to, () => {
      ctx.beginPath();
      ctx.arc(W / 2, H / 2, Math.hypot(W, H) * 0.52 * k, 0, Math.PI * 2);
      ctx.clip();
    });
    return;
  }
  if (c.how === "fade") {
    const half = c.u < 0.5;
    board(half ? c.from : c.to);
    ctx.save();
    ctx.globalAlpha = half ? minJerk(c.u * 2) : 1 - minJerk(c.u * 2 - 1);
    ctx.fillStyle = paper;
    ctx.fillRect(0, 0, W, H);
    ctx.restore();
    return;
  }
  // 翻页：这一张纸往左掀走，下面是新的一张。
  board(c.to);
  ctx.save();
  ctx.fillStyle = `rgba(20, 24, 40, ${0.16 * (1 - u)})`;
  ctx.fillRect(0, 0, W, H);
  ctx.translate(-W * 1.12 * u, -H * 0.06 * Math.sin(u * Math.PI));
  ctx.rotate(-0.05 * u);
  ctx.shadowColor = "rgba(20, 24, 40, 0.35)";
  ctx.shadowBlur = 40;
  ctx.shadowOffsetX = 14;
  ctx.fillStyle = paper;
  ctx.fillRect(0, 0, W, H);
  ctx.shadowColor = "transparent";
  ctx.shadowBlur = 0;
  ctx.shadowOffsetX = 0;
  ctx.beginPath();
  ctx.rect(0, 0, W, H);
  ctx.clip();
  board(c.from);
  ctx.restore();
}

const CAPTION_FONT = (n: number) => `600 ${n}px "SF Pro Text", -apple-system, "PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif`;
/** 画面里的字幕（导出的视频）：按画面高度定字号，最多两行。 */
export function drawCaption(ctx: CanvasRenderingContext2D, caption: string | null, W: number, H: number): void {
  if (!caption) return;
  const size = Math.round(H * 0.037);
  const font = CAPTION_FONT(size);
  const lines = wrapText(caption.replace(/[，。,.、；;：:]+$/, ""), W * 0.74, font).slice(0, 3);
  const lh = size * 1.42;
  const w = Math.max(...lines.map((l) => measure(l, font))) + size * 1.7;
  const h = lines.length * lh + size * 0.62;
  const [x, y] = [(W - w) / 2, H - h - size * 0.85];
  ctx.save();
  ctx.fillStyle = "rgba(24, 24, 28, 0.80)";
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, Math.min(h / 2, size * 0.62));
  ctx.fill();
  ctx.font = font;
  ctx.fillStyle = "#ffffff";
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  lines.forEach((l, i) => ctx.fillText(l, W / 2, y + size * 0.31 + lh * (i + 0.5)));
  ctx.restore();
}
