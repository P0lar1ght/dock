// 主持：Dock 自己。拿着笔把东西画出来，画完站到空地方讲，指给你看，别人说话时看着他。
//
// 走位是预先算好的（每秒 30 格，从头跑一遍弹簧），所以拖进度、导出视频时他总在同一个地方。
// 位置用「屏幕坐标」：他站在板前面，镜头动的时候人不跟着缩放。

import { backdropFloor, clamp, isBackdrop, isMood, isPose, lookOf, Pen, actorAt, boil, mix, paint, type CastState, type Mood, type PoseName, type Pt } from "dock-core/sketch";
import { feel } from "./feel.ts";
import { gazeTo, HALO, penAt } from "./stage.ts";
import type { Pt as Point } from "./motion.ts";
import { actorOf, backdropOf, boxOf, cameraAt, propOf, type CamSeg, type El, type Rect, type SceneRef, type Timeline, type Viewport } from "./timeline.ts";

const HZ = 30;
/** 人占屏幕高度的几成。 */
const SHARE = 0.29;
/** 手的舒服位置（1 倍大小、朝右、脚底为原点），笔杆从手伸到笔尖。 */
export const HAND: Pt = [44, -150];
/** 笔是一支长杆记号笔：笔尖高过头顶，写字时人不挡字。 */
export const PEN: Pt = [28, -72];
const SLACK: Pt = [15, 26];
/** 笔杆最多伸这么长：笔跑得比人快时，人被笔拽着走。 */
const REACH = 118;
/** 走位每一格记几个数：x、y、朝向、步子、速度、在画、地面、走在别人身后。 */
const COLS = 8;
/** 梯子最矮多高：差一点点就踮脚，不搬梯子。 */
const STEP = 26;

export const hostHeight = (view: { width: number; height: number }) => clamp(Math.min(view.height * SHARE, view.width * 0.28), 64, 420);

interface Pose { t: number; pose: PoseName; mood?: Mood; emote?: string; aim?: number }

export interface HostNow {
  /** 脚底（屏幕坐标）、大小、朝向（转身时在 −1..1 之间过）。 */
  x: number;
  y: number;
  k: number;
  dir: number;
  state: CastState;
  /** 正在画：笔尖在哪（屏幕坐标）。 */
  tip: Point | null;
  /** 地面（屏幕坐标）：脚比它高就是踩在梯子上。 */
  floor?: number;
  /** 正从别人身后走过去：先画他，再画台上的人。 */
  behind?: boolean;
  alpha: number;
}

const overlap = (a: Rect, b: Rect) => Math.max(0, Math.min(a.x + a.width, b.x + b.width) - Math.max(a.x, b.x)) * Math.max(0, Math.min(a.y + a.height, b.y + b.height) - Math.max(a.y, b.y));

/** 握笔的手放哪（人的坐标）：在笔尖和胸口之间，绕开自己的脸。 */
export function grip(tip: Pt, dir: number): Pt {
  const chest: Pt = [8 * dir, -112];
  const [dx, dy] = [tip[0] - chest[0], tip[1] - chest[1]];
  const d = Math.hypot(dx, dy) || 1;
  const pen = Math.hypot(...PEN);
  const x = tip[0] - (dx / d) * pen;
  const y = tip[1] - (dy / d) * pen;
  return y < -112 ? [dir > 0 ? Math.max(x, 42) : Math.min(x, -42), Math.max(y, -152)] : [x, y];
}

/** 笔的路线：每一笔预先取 48 个点。 */
interface PenRun { t0: number; t1: number; pts: Point[]; el: El }

/** 白纸底下也有一条桌边可以站。 */
const PAPER_FLOOR = 790;
const standable = (place: string) => place === "paper" || isBackdrop(place);

export class Host {
  private readonly tl: Timeline;
  private readonly segs: readonly CamSeg[];
  private readonly view: Viewport;
  readonly k: number;
  private n: number;
  private data: Float32Array;
  private poses: Pose[] = [];
  private runs: PenRun[];

  /** 后面还有戏（Agent 还在往下写）：不谢幕、不退场。 */
  private readonly open: boolean;
  /** 换了一份时间轴时，从原来站的地方接着走，不闪一下。 */
  private carry: { x: number; y: number; at: number } | null = null;

  constructor(tl: Timeline, segs: readonly CamSeg[], view: Viewport, open = false) {
    this.open = open;
    this.tl = tl;
    this.segs = segs;
    this.view = view;
    this.k = hostHeight(view) / 200;
    this.runs = tl.pens.filter((p) => p.t1 - p.t0 > 0.04).map((p) => {
      const n = actorOf(p.el) ? 40 : 28;
      return { t0: p.t0, t1: p.t1, el: p.el, pts: Array.from({ length: n + 1 }, (_, i) => penAt(p.el, i / n)) };
    });
    this.n = Math.ceil((tl.duration + 3) * HZ);
    this.data = new Float32Array(this.n * COLS);
    this.plan();
    this.act();
  }

  private toScreen(p: Point, t: number): Point {
    const cam = cameraAt(this.segs, t);
    return { x: (p.x - cam.cx) * cam.zoom + this.view.width / 2, y: (p.y - cam.cy) * cam.zoom + this.view.height / 2 };
  }
  private runAt(t: number): PenRun | null {
    let hit: PenRun | null = null;
    for (const r of this.runs) {
      if (r.t0 > t) break;
      if (t < r.t1) hit = r;
    }
    return hit;
  }
  private tipAt(r: PenRun, t: number): Point {
    const u = clamp((t - r.t0) / (r.t1 - r.t0)) * (r.pts.length - 1);
    const i = Math.min(r.pts.length - 2, Math.floor(u));
    return { x: mix(r.pts[i].x, r.pts[i + 1].x, u - i), y: mix(r.pts[i].y, r.pts[i + 1].y, u - i) };
  }
  /** 笔尖（屏幕坐标）；没在画 = null。 */
  tip(t: number): Point | null {
    const r = this.runAt(t);
    return r ? this.toScreen(this.tipAt(r, t), t) : null;
  }
  /** 正被画 / 被指的地方（画布坐标）：大家往那看。 */
  attention(t: number): Point | null {
    const r = this.runAt(t);
    return r ? this.tipAt(r, t) : null;
  }

  /** 这一刻主持该不该在场。 */
  private onStage(t: number): boolean {
    const s = this.tl.hosts.find((h) => t < h.t1 + 0.2) ?? this.tl.hosts[this.tl.hosts.length - 1];
    return s?.host !== false;
  }

  /** 镜头此刻对着哪一场。换场时镜头翻到一半才换过去，得看镜头，不能看戏演到哪。 */
  private placeAt(t: number) {
    const { cx, cy } = cameraAt(this.segs, t);
    let near: SceneRef | null = null;
    let last: SceneRef | null = null;
    for (const s of this.tl.scenes) {
      const r = s.scene;
      // 开场第一秒：布景马上就到，照它站。
      if (s.t <= Math.max(t, 1)) last = r;
      if (cx < r.x || cx > r.x + r.width || cy < r.y || cy > r.y + r.height) continue;
      if (s.t <= Math.max(t, 1) || !near) near = r;
    }
    return near ?? last;
  }
  /** 人站的那条线（屏幕坐标）：有布景就是它的地面，没有就是画面底边。 */
  private floorAt(t: number): number {
    const { height: H } = this.view;
    const bottom = H - Math.max(8, this.view.pad?.bottom ?? 0);
    const place = this.placeAt(t);
    if (!place?.backdrop || !standable(place.backdrop)) return bottom;
    const cam = cameraAt(this.segs, t);
    const line = isBackdrop(place.backdrop) ? backdropFloor(place.backdrop) : PAPER_FLOOR;
    return Math.min(bottom, (place.y + (line * place.height) / 900 + 34 - cam.cy) * cam.zoom + H / 2);
  }

  /** 屏幕上别挡住的东西（屏幕坐标），`w` 是有多不该挡。 */
  private obstacles(t: number): { r: Rect; w: number; id?: string }[] {
    const { width: W, height: H } = this.view;
    const out: { r: Rect; w: number; id?: string }[] = [];
    const cam = cameraAt(this.segs, t);
    const place = this.placeAt(t);
    for (const e of this.tl.frameAt(t).elements) {
      if (place && (this.tl.homeOf(e.id) ?? place.id) !== place.id) continue;
      if (e.type === "arrow" || e.type === "line" || backdropOf(e)) continue;
      const b = boxOf(e);
      // 会伸手、会冒火花的东西四周多留一点。
      const m = propOf(e) ? 34 : actorOf(e) ? 0 : 12;
      const r = { x: (b.x - m - cam.cx) * cam.zoom + W / 2, y: (b.y - m - cam.cy) * cam.zoom + H / 2, width: (b.width + m * 2) * cam.zoom, height: (b.height + m * 2) * cam.zoom };
      // 大背景框（几乎铺满）不算挡。
      if (r.width * r.height > W * H * 0.55) continue;
      out.push({ r, id: e.id, w: actorOf(e) ? 3 : e.type === "text" ? 2.4 : 1.4 });
    }
    return out;
  }

  /** 这段时间里最宽的那条字幕占的地方（屏幕坐标）：字幕压在最上层，站进去人就被盖掉一半。 */
  private captionBox(t0: number, t1: number): Rect | null {
    const { width: W, height: H } = this.view;
    const size = Math.max(14, H * 0.037);
    let wide = 0;
    this.tl.steps.forEach((s, i) => {
      // 角色自己说的话在气泡里，不出字幕。
      if (this.tl.hosts[i]?.who) return;
      for (const q of s.sentences) if (q.t0 <= t1 && q.t1 >= t0) wide = Math.max(wide, [...q.text].reduce((n, c) => n + (c.charCodeAt(0) > 0x2e7f ? 1 : 0.56), 0));
    });
    if (!wide) return null;
    const line = W * 0.74;
    const lines = Math.min(3, Math.ceil((wide * size) / line));
    const [w, h] = [Math.min(line, wide * size) + size * 1.7, lines * size * 1.42 + size * 0.62];
    return { x: (W - w) / 2, y: H - h - size * 0.85, width: w, height: h };
  }

  /** 歇着的时候站哪：不挡东西、离得近、靠边。 */
  private rest(t: number, from: Point, later: readonly number[] = []): Point {
    const { width: W, height: H } = this.view;
    const pad = this.view.pad ?? { top: 0, right: 0, bottom: 0, left: 0 };
    const [w, h] = [96 * this.k, 205 * this.k];
    // 这会儿有谁、待会儿谁要走过来，都躲开。
    const place = this.placeAt(t);
    const boxes = [t, ...later].filter((q) => q === t || this.placeAt(q)?.id === place?.id).map((q) => this.obstacles(q));
    const said = this.captionBox(t - 1, Math.max(t, ...later) + 0.4);
    if (said) for (const some of boxes) some.push({ r: said, w: 4 });
    // 有背景就站在它的地面上，没有就靠下站；没空地就先退到场外。
    const floor = this.floorAt(t);
    let best = { x: W - w, y: floor, c: Infinity };
    if (place?.backdrop && standable(place.backdrop)) for (const x of [-90 * this.k, W + 90 * this.k]) {
      const c = 1.5 + (Math.abs(x - from.x) / W) * 0.3;
      if (c < best.c) best = { x, y: floor, c };
    }
    // 站在地上；挤不下就从画面底下探出上半身。
    for (const peek of [false, true]) {
      const y = peek ? H + h * 0.36 : floor;
      for (let xi = 0; xi <= 12; xi++) {
        const x = pad.left + w * 0.65 + ((W - pad.left - pad.right - w * 1.3) * xi) / 12;
        const me = { x: x - w / 2, y: y - h, width: w, height: Math.min(h, H - y + h) };
        let c = 0;
        for (const some of boxes) c = Math.max(c, some.reduce((n, { r, w: k }) => n + (overlap(me, r) * k) / (w * h), 0));
        c = c * 7 + (Math.hypot(x - from.x, (y - from.y) * 0.7) / W) * 0.55 + Math.min(xi, 12 - xi) * 0.03 + (peek ? (pad.bottom > 40 ? 1.2 : 0.32) : 0);
        if (c < best.c) best = { x, y, c };
      }
    }
    return best;
  }

  /** 站在 `at` 的话，`t` 时会不会和谁叠在一起。 */
  private crowded(t: number, at: Point): boolean {
    const [w, h] = [96 * this.k, 205 * this.k];
    const me = { x: at.x - w / 2, y: at.y - h, width: w, height: h };
    return this.obstacles(t).some(({ r, w: k }) => k >= 3 && overlap(me, r) > w * h * 0.16);
  }

  /** 画这一笔时人在笔的哪一边：1 = 站左边朝右写。挑不挡人、不出画的那边，差不多就不换边。 */
  private sideFor(r: PenRun, last: number): number {
    const k = this.k;
    const W = this.view.width;
    const boxes = this.obstacles(r.t0);
    const own = boxOf(r.el);
    const [a, b] = [this.toScreen(own, r.t0), this.toScreen({ x: own.x + own.width, y: own.y + own.height }, r.t0)];
    boxes.push({ r: { x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y }, w: 1.5 });
    const floor = this.floorAt(r.t0);
    const cost = (dir: number) => {
      let c = dir === last ? 0 : 0.25;
      for (const u of [0, 0.5, 1]) {
        const tip = this.toScreen(r.pts[Math.round(u * (r.pts.length - 1))], r.t0);
        const x = tip.x - (HAND[0] + PEN[0]) * k * dir;
        if (x < 40 * k || x > W - 40 * k) c += 2;
        const y = Math.min(floor, tip.y - (HAND[1] + PEN[1]) * k);
        const me = { x: x - 40 * k, y: y - 200 * k, width: 80 * k, height: floor - y + 200 * k };
        for (const { r: b, w } of boxes) c += (overlap(me, b) * w) / (80 * 200 * k * k);
      }
      return c;
    };
    return cost(1) <= cost(-1) ? 1 : -1;
  }

  private plan(): void {
    const { width: W, height: H } = this.view;
    const k = this.k;
    const d = this.data;
    let pos: Point = { x: W + 90 * k, y: this.floorAt(0.1) };
    let vel: Point = { x: 0, y: 0 };
    let goal = this.rest(0.1, { x: W * 0.8, y: pos.y });
    let dir = -1;
    let face = -1;
    let phase = 0;
    let restUntil = -1;
    let pen: Point | null = null;
    let peeking = false;
    let run: PenRun | null = null;
    let ground = pos.y;
    for (let i = 0; i < this.n; i++) {
      const t = i / HZ;
      const floor = this.floorAt(t);
      // 换场、推镜头时地面在屏幕上挪了：人是站在地上的，跟着挪，不是慢慢飘过去。
      if (floor !== ground && !peeking) {
        pos.y += floor - ground;
        goal.y += floor - ground;
      }
      ground = floor;
      // 提前 0.3 秒动身，落笔时人已经到了；镜头还没换过去的不算。
      const soon = this.runs.find((q) => q.t0 > t && q.t0 - t < 0.3);
      const r = this.runAt(t) ?? (soon && this.placeAt(soon.t0)?.id === this.placeAt(t)?.id ? soon : null);
      let stiff = 60;
      if (!this.onStage(t) || (!this.open && t > this.tl.duration + 0.4)) {
        goal = { x: pos.x > W / 2 ? W + 120 * k : -120 * k, y: pos.y };
        restUntil = -1;
        pen = null;
      } else if (r) {
        const tip = this.toScreen(this.tipAt(r, Math.max(t, r.t0)), t);
        pen = tip;
        if (r !== run) dir = this.sideFor(r, dir);
        run = r;
        // 高处踩着梯子写，矮处站在地上伸手写：越低人站得越开，身子不挡画。
        const up = (floor - tip.y) / k + HAND[1] + PEN[1];
        const aside = HAND[0] + PEN[0] + clamp(-up / 120) * 34;
        const want = { x: tip.x - aside * k * dir, y: floor - (up > STEP ? up : 0) * k };
        // 手够得着就站着不动，够不着才挪步。
        const [ex, ey] = [want.x - goal.x, want.y - goal.y];
        const [sx, sy] = [SLACK[0] * k, SLACK[1] * k];
        goal = { x: goal.x + Math.sign(ex) * Math.max(0, Math.abs(ex) - sx), y: goal.y + Math.sign(ey) * Math.max(0, Math.abs(ey) - sy) };
        if (up <= STEP) goal.y = floor;
        goal.y = Math.min(goal.y, floor);
        peeking = false;
        restUntil = -1;
        stiff = 190;
      } else if (t > restUntil) {
        // 笔停了：找个空地方站，站到下一笔开始。
        const next = this.runs.find((q) => q.t0 > t)?.t0 ?? this.tl.duration + 1;
        const step = this.tl.steps.find((s) => s.end > t)?.end ?? next;
        restUntil = Math.min(next - 0.3, Math.max(step + 0.2, t + 0.8));
        pen = null;
        if (next - t > 0.75) {
          const until = Math.min(next, restUntil, this.tl.duration);
          goal = this.rest(Math.min(this.tl.duration, (t + Math.min(next, t + 2)) / 2), pos, [until]);
          peeking = goal.y > H;
        }
      } else if (i % 12 === 0 && !peeking && this.crowded(Math.min(t + 0.7, this.tl.duration), goal)) {
        // 有人走过来了：让开。
        goal = this.rest(Math.min(t + 0.7, this.tl.duration), pos, [Math.min(t + 1.6, this.tl.duration)]);
        peeking = goal.y > H;
      }
      // 镜头推拉时地面在屏幕上会动，人跟着地面走。
      if (!r && !peeking) goal.y = floor;
      // 临界阻尼弹簧，限速。
      const c = 2 * Math.sqrt(stiff);
      vel.x += ((goal.x - pos.x) * stiff - vel.x * c) / HZ;
      vel.y += ((goal.y - pos.y) * stiff - vel.y * c) / HZ;
      const max = (r ? 2600 : 900) * Math.max(0.6, k);
      const sp = Math.hypot(vel.x, vel.y);
      if (sp > max) {
        vel.x *= max / sp;
        vel.y *= max / sp;
      }
      pos = { x: pos.x + vel.x / HZ, y: pos.y + vel.y / HZ };
      const speed = Math.hypot(vel.x, vel.y) / k;
      phase += (speed / HZ / 105) * Math.PI * 2;
      // 走着时朝走的方向；画着时朝笔；站着时朝画面中间。
      const to = r ? dir : speed > 60 && Math.abs(vel.x) > 30 * k ? Math.sign(vel.x) : pos.x > W / 2 ? -1 : 1;
      if (!r) dir = to;
      face += clamp(to - face, -10 / HZ, 10 / HZ);
      d.set([pos.x, pos.y, face, phase, speed, r && pen && t >= r.t0 ? 1 : 0, floor, 0], i * COLS);
    }
    this.tuck();
  }

  /** 赶路时路过谁，从身后绕过去，不从人家脸前穿。只在没挡着谁的那一格换前后，看不出跳。 */
  private tuck(): void {
    const d = this.data;
    const [w, h] = [84 * this.k, 200 * this.k];
    const moving = (i: number) => d[i * COLS + 5] === 0 && d[i * COLS + 4] > 40;
    for (let a = 0; a < this.n; a++) {
      if (!moving(a)) continue;
      let b = a;
      while (b + 1 < this.n && moving(b + 1)) b++;
      // 走得远才会路过谁；挪一两步不用查。
      if (Math.abs(d[b * COLS] - d[a * COLS]) > w) {
        const crossing = (i: number) => {
          const [x, y] = [d[i * COLS], d[i * COLS + 1]];
          return this.obstacles(Math.min(i / HZ, this.tl.duration)).some(({ r, w: heavy }) => heavy !== 2.4 && overlap({ x: x - w / 2, y: y - h, width: w, height: h }, r) > 0);
        };
        const clear: number[] = [];
        for (let i = a; i <= b; i += 3) if (!crossing(i)) clear.push(i);
        // 出发时就挨着刚画完的那个：第一格就换，他正转身走开。
        const from = clear[0] !== undefined && clear[0] - a < 9 ? clear[0] : a;
        for (let i = from; i <= b; i++) d[i * COLS + 7] = 1;
      }
      a = b;
    }
    this.climb();
  }

  /** 梯子架在谁跟前：人和梯子都到他身后去，不挡脸。正画着的那一个不算（总得站在它前面画）。 */
  private climb(): void {
    const d = this.data;
    const [w, h] = [84 * this.k, 200 * this.k];
    const up = (i: number) => d[i * COLS + 6] - d[i * COLS + 1] > 50 * this.k;
    const meets = (i: number, mine: ReadonlySet<string>) => {
      const [x, y, floor] = [d[i * COLS], d[i * COLS + 1], d[i * COLS + 6]];
      const me = { x: x - w / 2, y: y - h, width: w, height: Math.max(h, floor - y + h) };
      return this.obstacles(Math.min(i / HZ, this.tl.duration)).some((o) => o.w !== 2.4 && !mine.has(o.id ?? "") && overlap(me, o.r) > 0);
    };
    for (let a = 0; a < this.n; a++) {
      if (!up(a)) continue;
      let b = a;
      while (b + 1 < this.n && up(b + 1)) b++;
      const mine = new Set(this.runs.filter((r) => r.t0 < b / HZ && r.t1 > a / HZ).map((r) => r.el.id));
      let hit = false;
      for (let i = a; i <= b && !hit; i += 3) hit = meets(i, mine);
      if (hit) {
        // 换前后的那一格挪到没挨着谁的地方，看不出跳。
        const free = (i: number) => d[i * COLS + 5] === 0 && meets(i, mine);
        while (a > 0 && free(a - 1)) a--;
        while (b + 1 < this.n && free(b + 1)) b++;
        for (let i = a; i <= b; i++) d[i * COLS + 7] = 1;
      }
      a = b;
    }
  }

  /** 什么时候摆什么姿势。 */
  private act(): void {
    const list = this.poses;
    list.push({ t: -9, pose: "stand", mood: "happy" });
    const lines = this.tl.steps.flatMap((s, si) => s.sentences.map((q) => ({ ...q, si })));
    let n = 0;
    for (const l of lines) {
      const h = this.tl.hosts[l.si];
      if (h?.host === false) continue;
      if (h?.who) {
        // 别人在说：听着。
        list.push({ t: l.t0, pose: "stand", mood: "curious", emote: "" });
        continue;
      }
      const f = feel(l.text, n++);
      const pose = h?.host?.pose && isPose(h.host.pose) ? h.host.pose : f.pose;
      const mood = h?.host?.mood && isMood(h.host.mood) ? h.host.mood : f.mood;
      list.push({ t: l.t0, pose, mood, emote: h?.host?.mood || h?.host?.pose ? undefined : (f.emote ?? "") });
      const long = l.t1 - l.t0;
      // 一句话长：说到一半换个手势。
      if (long > 3.4) list.push({ t: l.t0 + Math.min(2.8, long * 0.5), pose: n % 2 ? "explain" : "talk", mood, emote: "" });
    }
    const end = this.tl.steps[this.tl.steps.length - 1];
    if (end && !this.open) list.push({ t: end.end + 0.1, pose: "bow", mood: "happy", emote: "" });
  }

  /** 从另一份演出接手：`t` 时他在哪，就从哪走过来。 */
  follow(prev: Host, t: number, clock: number): void {
    const [a, b] = [prev.spot(t, clock), this.spot(t, clock)];
    const d = Math.hypot(a.x - b.x, a.y - b.y);
    this.carry = d > 2 && d < this.view.width ? { x: a.x - b.x, y: a.y - b.y, at: clock } : null;
  }
  private spot(t: number, clock: number): Point {
    const i = Math.round(clamp(t, 0, (this.n - 2) / HZ) * HZ);
    const c = this.lag(clock);
    return { x: this.data[i * COLS] + c.x, y: this.data[i * COLS + 1] + c.y };
  }
  private lag(clock: number): Point {
    if (!this.carry) return { x: 0, y: 0 };
    const u = clamp((clock - this.carry.at) / 0.7);
    const k = 1 - u * u * (3 - 2 * u);
    return { x: this.carry.x * k, y: this.carry.y * k };
  }

  /** `idle`：画面停在这一刻等下文等了多久（秒）。 */
  at(t: number, clock: number, look: Point | null, idle = 0): HostNow | null {
    const f = clamp(t, 0, (this.n - 2) / HZ) * HZ;
    const i = Math.floor(f);
    const u = f - i;
    const g = (j: number) => mix(this.data[i * COLS + j], this.data[(i + 1) * COLS + j], u);
    const late = this.lag(clock);
    const [x, y, face, phase, speed] = [g(0) + late.x, g(1) + late.y, g(2), g(3), idle ? 0 : g(4)];
    const k = this.k;
    if (x < -100 * k || x > this.view.width + 100 * k) return null;
    const drawing = this.data[i * COLS + 5] > 0;
    const tip = drawing ? this.tip(t) : null;
    let pi = 0;
    for (let j = 0; j < this.poses.length; j++) if (this.poses[j].t <= t) pi = j;
    const p = this.poses[pi];
    const before = this.poses[Math.max(0, pi - 1)];
    const dir = face >= 0 ? 1 : -1;
    const sp = this.tl.frameAt(t).speaking;
    const mine = sp && !sp.who;
    const moving = clamp((speed - 40) / 160);
    const state: CastState = {
      role: "host", id: 3, pose: p.pose, mood: p.mood, since: t - p.t, fromPose: before.pose, fromMood: before.mood, emote: p.emote,
      talk: mine ? sp.level : 0, flip: dir < 0, hold: null,
    };
    const head: Point = { x, y: y - 160 * k };
    state.gaze = gazeTo(head, tip ?? look ?? null, clock, 3);
    let [px, py] = [x, y];
    if (tip) {
      const hand: Point = { x: x + HAND[0] * k * dir, y: y + HAND[1] * k };
      const d = Math.hypot(tip.x - hand.x, tip.y - hand.y);
      if (d > REACH * k) {
        px += (tip.x - hand.x) * (1 - (REACH * k) / d);
        // 笔再低，脚也不踩到地面下面去。
        py = Math.min(Math.max(y, g(6)), py + (tip.y - hand.y) * (1 - (REACH * k) / d));
      }
      // 拿笔：手跟着笔尖走，身子微微跟着动。笔杆从胸口朝笔尖的方向伸出去。
      state.pose = "write";
      state.since = 9;
      state.emote = "";
      delete state.fromPose;
      state.reach = grip([(tip.x - px) / k, (tip.y - py) / k], dir);
      if (mine) state.mood = p.mood;
      else state.mood = "happy";
    } else if (speed > 420) {
      state.pose = "run";
      state.since = 9;
      state.emote = "";
      delete state.fromPose;
    }
    if (idle > 0 && !tip) {
      // 等着下文：站着琢磨，偶尔抬头看看观众。
      state.fromPose = p.pose;
      state.fromMood = p.mood;
      state.pose = "think";
      state.mood = "thinking";
      state.since = idle;
      state.emote = "";
      state.talk = 0;
    }
    if (moving > 0 && state.pose !== "run") state.walk = { phase, amount: moving };
    // 转身：侧过来一下，不缩成一条线。
    return { x: px, y: py, k, dir: mix(0.55, 1, Math.min(1, Math.abs(face))), state, tip, floor: g(6), behind: !idle && this.data[i * COLS + 7] > 0, alpha: 1 };
  }
}

/** 脚下的人字梯，从脚底一直到地上。 */
function ladder(ctx: CanvasRenderingContext2D, height: number, seed: number): void {
  const p = new Pen(seed, 3, 0.6);
  const wood = { fill: "#ffd8a8", w: 2.4 };
  const spread = 24 + height * 0.07;
  const at = (y: number) => 24 + ((spread - 24) * y) / height;
  for (let y = 36; y < height - 12; y += 36) p.tube([[-at(y), y], [at(y), y]], 7, 7, { fill: "#ffc078", w: 2.2 });
  for (const s of [-1, 1]) p.tube([[24 * s, 4], [spread * s, height]], 8, 8, wood);
  p.tube([[-34, 4], [34, 4]], 11, 11, wood);
  paint(ctx as never, p.marks);
}

/** 画主持（屏幕坐标），连同手里那支笔。 */
export function drawHost(ctx: CanvasRenderingContext2D, h: HostNow, clock: number, still = false, halo = false): { mouth: Point; top: Point; head: Point; headR: number } {
  const size = lookOf("host").size;
  const { marks, at } = actorAt({ ...h.state, still: still || undefined }, clock);
  ctx.save();
  ctx.globalAlpha *= h.alpha;
  const lift = (h.floor ?? h.y) - h.y;
  // 脚下一小片影子：人站在板前面，不是画在板上的。
  ctx.save();
  ctx.translate(h.x, h.y + Math.max(0, lift));
  ctx.scale(1, 0.24);
  ctx.beginPath();
  ctx.arc(0, 0, 34 * h.k, 0, Math.PI * 2);
  ctx.fillStyle = "rgba(20, 24, 40, 0.10)";
  ctx.fill();
  ctx.restore();
  ctx.translate(h.x, h.y);
  if (lift > 6 * h.k) {
    ctx.save();
    ctx.scale(h.k, h.k);
    ladder(ctx, lift / h.k, 4 + boil(clock, still) * 3);
    ctx.restore();
  }
  ctx.scale((h.k * h.dir) / size, h.k / size);
  paint(ctx as never, marks, halo ? { halo: HALO } : {});
  if (h.tip) {
    const p = new Pen(4 + boil(clock, still) * 3, 3, 0.5);
    const hand = at.handA;
    const tip: Pt = [((h.tip.x - h.x) / h.k) * size, ((h.tip.y - h.y) / h.k) * size];
    const [dx, dy] = [tip[0] - hand[0], tip[1] - hand[1]];
    const d = Math.hypot(dx, dy) || 1;
    const [ux, uy] = [dx / d, dy / d];
    const back: Pt = [hand[0] - ux * 20, hand[1] - uy * 20];
    const neck: Pt = [tip[0] - ux * 12, tip[1] - uy * 12];
    p.tube([back, neck], 12, 11, { fill: "#4dabf7", w: 2.6 });
    p.tube([neck, [tip[0] - ux * 3, tip[1] - uy * 3]], 8, 4, { fill: "#1e1e1e", w: 1.6 });
    p.tube([back, [back[0] + ux * 7, back[1] + uy * 7]], 12.5, 12.5, { fill: "#1971c2", w: 2.6 });
    paint(ctx as never, p.marks);
  }
  ctx.restore();
  const put = (p: Pt): Point => ({ x: h.x + (p[0] * h.k) / size, y: h.y + (p[1] * h.k) / size });
  return { mouth: put(at.mouth), top: put(at.top), head: put(at.head), headR: (at.headR * h.k) / size };
}

