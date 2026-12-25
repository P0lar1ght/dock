// 工位：在跑的会话站在画布上干活的样子——人、他手上那样东西、脚下走过的步子，画在一张 canvas 上。
// 演哪一幕由 now.ts 定，怎么画在 paint.ts，这里管什么时候换幕、什么时候画、画面从哪来。
//
// - 换幕有个最短时长（dwell）：一口气跑一串小工具时跳到最新的，跳过的在脚印里数得到；
// - 一件事完了模型还没动静：过一会儿换成「在想」；
// - 第一次出现由笔把人画出来（和 Actor 用同一个 key：跑完换回 Actor 不重画）；
// - 不在视野里、1D 盖着时不画；减少动效：一幕只画定住的一张。

import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useViewportStore } from "@xyflow/react";
import { Pen, actorAt, chatter, mix, type CastState, type Pt } from "dock-core/sketch";
import type { Turn } from "dock-core";
import { useDarkTheme } from "../../../dock/prefs";
import { useToolOutput, useWritingItems } from "../../../dock/liveTools";
import { GatewayScope, useThreadSelector } from "../../../dock/store";
import type { Person } from "../figure";
import { addJob, dropJob, finishJob, LINGER_MS, mayDraw, reducedMotion, shouldDraw } from "../pen";
import { join, now as clockNow, pace, type Seat } from "../folk/loop";
import { Brush, CODE, wantGlyphs, wield } from "../theater/brush";
import { nowOf, type Now, type Scene } from "./now";
import { say } from "./moves";
import { LOOK, dwell, paintFar, paintScene, paintTrail, placeOf, type Out, type Place, type Stage } from "./paint";
import { liveScreen, ScreenFeed, shotImage, type Side } from "./screens";
import { Watch } from "./watch";

/** 台面比节点多出来的边：挥手、齿轮、举起来的笔不被裁掉。 */
const EDGE = { left: 34, top: 24, right: 30, bottom: 48 };
/** 脚印那一行的中线离地面多远（和名字下面那行说明齐平）。 */
const TRAIL_Y = 35;
/** 笔把人画出来要多久。 */
const DRAW_IN = 1.05;
/** 一件事完了多久还没下文，就当在想下一步。 */
const PONDER = 2.6;
/** 画在台上、数据里没有的字。 */
const FIXED = `${Object.values(LOOK).map((l) => l.name).join("")}你说没成做完了改有别的输出还画面打开中前步秒分过挂个都前面人已经去等他回来…×✓✗●↑↓+−0123456789.`;

class Post {
  readonly el: HTMLCanvasElement;
  private readonly ctx: CanvasRenderingContext2D;
  private readonly brush: Brush;
  private watch: Watch | null = null;
  person: Person;
  dark = false;
  far = false;
  visible = true;
  owner = "";
  host = "";
  sessionId = "";
  /** 换了幕叫一声：外面按它决定开不开实时画面。 */
  onScene: (s: Scene) => void = () => {};
  private place: Place = placeOf(420, 190);
  private res = 1;
  private now: Now = { scene: null, idle: false, clue: "", runs: [], before: 0 };
  private shown: Scene | null = null;
  /** 在想下一步时，刚才那一幕。 */
  private behind: Scene | null = null;
  private shownAt = 0;
  private doneAt: number | null = null;
  private stepAt = -9;
  private seat: Seat | null = null;
  private clock: number;
  private last = 0;
  // 笔画到几成；1 = 画完了。
  private u = 1;
  private job = 0;
  private tip: Pt | null = null;
  /** 换幕时人从哪走过来（写字的站在纸前面）。 */
  private x = 0;

  constructor(el: HTMLCanvasElement, person: Person) {
    this.el = el;
    this.ctx = el.getContext("2d")!;
    this.brush = new Brush(this.ctx);
    this.person = person;
    this.clock = person.id * 0.37;
    wantGlyphs(FIXED);
  }

  size(w: number, feet: number, res: number): void {
    const { el } = this;
    this.place = placeOf(w, feet);
    const [cw, ch] = [w + EDGE.left + EDGE.right, feet + EDGE.top + EDGE.bottom];
    // 放得很大时封顶：一张画布几十兆像素没必要，也占内存。
    this.res = Math.min(res, Math.sqrt(9e6 / (cw * ch)));
    el.style.cssText = `position:absolute;pointer-events:none;left:${-EDGE.left}px;top:${-EDGE.top}px;width:${cw}px;height:${ch}px`;
    el.width = Math.round(cw * this.res);
    el.height = Math.round(ch * this.res);
    this.wake();
  }

  enter(drawKey: string): void {
    if (shouldDraw(drawKey)) {
      this.u = 0;
      this.job = addJob({ point: () => this.nib(), el: () => this.el });
      this.tip = [0, -170];
    }
    this.seat = join(this.draw);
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

  set(now: Now): void {
    if (now.runs.length !== this.now.runs.length || now.runs[now.runs.length - 1]?.n !== this.now.runs[this.now.runs.length - 1]?.n) this.stepAt = clockNow();
    this.now = now;
    const s = now.scene;
    if (s) wantGlyphs([s.cap, s.right, s.text, s.old, s.place, this.owner, now.clue, ...s.fresh, ...s.live, ...s.names, ...s.rows.slice(0, 60).map((r) => r.text), ...s.moves.map((m) => `${say(m)}${m.text}${m.target}`)].join(""));
    this.wake();
  }

  private nib(): { x: number; y: number } | null {
    if (!this.tip) return null;
    const r = this.el.getBoundingClientRect();
    const k = r.width / (this.el.width / this.res);
    return { x: r.left + (EDGE.left + this.place.px + this.tip[0] * this.place.k) * k, y: r.top + (EDGE.top + this.place.feet + this.tip[1] * this.place.k) * k };
  }

  /** 该演哪一幕：最新的那件事；上一幕还没演够就再等等。 */
  private pick(t: number): Scene | null {
    const next = this.now.scene;
    const was = this.shown;
    if (!next) return was;
    const pondering = !!was && was.key === `${next.key}~`;
    if (was && next.key === was.key) {
      if (was.open && !next.open) this.doneAt = t;
      return (this.shown = next);
    }
    // 在想下一步：同一件事又有了动静才回去。
    if (pondering && !next.open) return was;
    // 上一幕还没演够、命令的结果刚出来：再留一会儿。
    // （减少动效时一幕只画一张，没有「演够」，直接换到最新的。）
    if (was && !pondering && !reducedMotion() && (t - this.shownAt < dwell(was) || (was.kind === "run" && this.doneAt !== null && t - this.doneAt < 0.7))) return was;
    // 刚打开画布：早就在干的直接是那时候的样子。
    const ago = was ? 0 : Math.min(60, Math.max(0, (Date.now() - next.at) / 1000));
    this.shownAt = t - ago;
    this.doneAt = next.open ? null : t - ago;
    this.shown = next;
    this.onScene(next);
    return next;
  }
  private ponder(t: number, s: Scene): Scene {
    // 人派出去了：在等他，不是在想。
    if (!this.now.idle || s.open || s.kind === "kid" || s.key.endsWith("~") || t - Math.max(this.doneAt ?? t, this.shownAt) < PONDER) return s;
    this.shownAt = t;
    this.doneAt = null;
    this.behind = s;
    return (this.shown = { ...s, key: `${s.key}~`, kind: "think", open: true, text: "", at: Date.now(), took: null });
  }

  private draw = (t: number): number => {
    const dt = Math.min(0.1, Math.max(0, t - this.last));
    this.last = t;
    if (!this.visible) return Infinity;
    // 1D 盖着：隔一会儿看看退回来没有。
    if (this.el.closest(".sw-focus") && this.u >= 1) return 0.4;
    const still = reducedMotion();
    if (!still) this.clock += dt;
    const { ctx, brush: b, place: P } = this;
    b.dark = this.dark;
    b.px = this.res;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, this.el.width, this.el.height);
    ctx.setTransform(this.res, 0, 0, this.res, EDGE.left * this.res, (EDGE.top + P.feet) * this.res);

    if (this.u < 1) return this.appear(dt);

    let s = this.pick(t);
    if (!s) return still ? Infinity : 0.3;
    s = this.ponder(t, s);
    const e = still ? 99 : t - this.shownAt;
    const picture = this.picture(s);
    const focus = this.focus(s, picture, t);
    const stage: Stage = { scene: s, e, done: this.doneAt === null ? null : still ? 99 : t - this.doneAt, clock: this.clock, clue: this.now.clue, ...(s.key.endsWith("~") && this.behind ? { behind: this.behind } : {}), picture, ...(focus ? { focus } : {}), owner: this.owner, sleeve: String(this.person.look.color ?? "#a5d8ff"), place: P };
    const out = this.far ? paintFar(b, stage) : paintScene(b, stage);
    if (!this.far) paintTrail(b, this.now, P.w - 2, TRAIL_Y, t - this.stepAt);
    this.human(out, dt, s);
    // 减少动效：画定这一张；完了还没下文，过一会儿来换成「在想」。
    if (still) return this.now.idle && !s.open ? PONDER : Infinity;
    return pace();
  };

  private picture(now: Scene): HTMLImageElement | null {
    const s = now.key.endsWith("~") && this.behind ? this.behind : now;
    if (s.kind !== "web" && s.kind !== "desk") return null;
    // 知道落点的那一下按当时的截图算的坐标：对着截图点才准。
    const at = s.moves.some((m) => m.at);
    const shot = s.shot ? shotImage(this.host, this.sessionId, s.shot, () => this.wake()) : null;
    if (at && shot) return shot;
    return liveScreen(this.host, this.sessionId, s.kind) ?? shot;
  }

  /** 没有落点时：实时画面上哪块刚变过。 */
  private focus(s: Scene, img: HTMLImageElement | null, t: number): Stage["focus"] {
    if (!img || (s.kind !== "web" && s.kind !== "desk") || s.moves.some((m) => m.at) || img !== liveScreen(this.host, this.sessionId, s.kind)) return undefined;
    const hit = (this.watch ??= new Watch()).look(img, t);
    return hit ? { at: hit.at, for: t - hit.since } : undefined;
  }

  /** 笔把他画出来：画完才开始干活。 */
  private appear(dt: number): number {
    if (mayDraw(this.job, performance.now())) this.u = Math.min(1, this.u + dt / DRAW_IN);
    const { role, look, id } = this.person;
    const { marks } = actorAt({ role, look, id, pose: "stand", mood: "calm", since: 9, emote: "" }, this.clock);
    this.brush.at(this.place.px, 0, () => (this.tip = this.brush.reveal(marks, Math.max(0.001, this.u)) ?? this.tip), { k: this.place.k });
    if (this.u < 1) return 0;
    const job = this.job;
    this.job = 0;
    finishJob(job);
    window.setTimeout(() => dropJob(job), LINGER_MS);
    this.shownAt = this.last;
    return 0;
  }

  private human(o: Out, dt: number, s: Scene): void {
    const { brush: b, place: P, clock } = this;
    const { role, look, id } = this.person;
    const k = o.k ?? P.k;
    const want = o.x ?? P.px;
    // 换幕时从原来站的地方走回去，不瞬移。
    this.x = o.x !== undefined || !this.x || dt <= 0 ? want : mix(this.x, want, 1 - Math.exp(-dt / 0.12));
    const x = this.x;
    const roam = Math.abs(want - x) > 3;
    const state: CastState = { role, look, id, pose: o.pose, mood: o.mood, since: o.since ?? 9, hold: o.hold, emote: o.emote, gaze: o.gaze, flip: o.flip || (roam && want < x), reach: o.reach, walk: roam ? { phase: x / 14, amount: 0.9 } : o.walk?.amount ? o.walk : undefined, talk: s.kind === "say" && s.open ? chatter(clock) * 0.6 : 0, still: reducedMotion() };
    b.shadow(x, 0, 46 * k);
    const { marks, at } = actorAt(state, clock);
    const hand: Pt = [x + at.handA[0] * k, at.handA[1] * k];
    if (o.held) wield(b, clock, o.held.kind, o.held.to, hand);
    if (o.glove) this.glove(o.glove, hand);
    if (o.lens) this.lens(o.lens, hand);
    b.at(x, 0, () => b.body(marks), { k });
  }

  /** 伸进画面里的那只手：一根线连回他身上，袖子是他衣服的颜色——几个人同时动手也知道是谁的。 */
  private glove({ tip, press, away }: NonNullable<Out["glove"]>, from: Pt): void {
    const b = this.brush;
    const k = 0.58;
    const to: Pt = [mix(from[0] + 18, tip[0] + 2, away), mix(from[1], tip[1] + 3, away)];
    const cuff: Pt = [to[0] + 40 * k, to[1] + 62 * k];
    const mid: Pt = [(cuff[0] + from[0]) / 2, Math.max(cuff[1], from[1]) + 20];
    b.pen(3, (p) => p.curve([from, mid, cuff], { ink: "#868e96", w: 1.9 }), 1, 1.9, 0.8);
    const p = new Pen(4, 2.8, 0.7);
    p.tube([[30, 47], [42, 66]], 24, 27, { fill: String(this.person.look.color ?? "#a5d8ff"), w: 2.8 });
    p.blob([[12, 26], [22, 20], [38, 26], [43, 40], [34, 54], [20, 50], [12, 40]], { fill: "#ffe3cf", w: 2.8 });
    p.tube([[3, 4], [19, 33]], 12, 14, { fill: "#ffe3cf", w: 2.8 });
    b.at(to[0], to[1], () => b.body(p.marks), { k: k * (1 - press * 0.16) });
  }

  private lens({ at: [x, y], row, left }: NonNullable<Out["lens"]>, hand: Pt): void {
    const b = this.brush;
    const { ctx } = this;
    const r = 27;
    const far = Math.hypot(hand[0] - x, hand[1] - y) || 1;
    const q: Pt = [(hand[0] - x) / far, (hand[1] - y) / far];
    b.pen(5, (p) => p.tube([[x + q[0] * r, y + q[1] * r], [hand[0] + q[0] * 6, hand[1] + q[1] * 6]], 7, 9, { fill: "#8a5a2b" }), 1, 2);
    ctx.save();
    ctx.beginPath();
    ctx.arc(x, y, r, 0, 7);
    ctx.fillStyle = b.color("#fffbe6");
    ctx.fill();
    ctx.clip();
    b.text(row, x + (left - x) * 1.55, y, 20, { font: /[\u4e00-\u9fff]/.test(row) ? undefined : CODE });
    ctx.restore();
    b.pen(5, (p) => p.ellipse(x, y, r, r, { fill: null, w: 4.4 }), 1, 4.4);
  }
}

/** 画布缩放分几档：清晰度按档换，不跟着捏合每帧重开一张。 */
const zoomStep = (z: number): number => Math.min(2.4, Math.max(0.5, 2 ** (Math.ceil(Math.log2(z) * 2) / 2)));

export interface StationProps {
  host: string;
  sessionId: string;
  person: Person;
  cwd: string;
  /** 桌面那块屏幕写谁的：「你的电脑」/「vps 的桌面」。 */
  owner: string;
  w: number;
  feet: number;
  drawKey: string;
  /** 拉远了：只画人和一样大东西。 */
  far: boolean;
  /** 正演到浏览器 / 桌面：外面给一颗「展开来操作」。 */
  onSide?: (side: Side | null) => void;
}

/** 要开着哪台就连哪台：画布上可以同时有几台主机的会话。 */
export function Station(props: StationProps) {
  return (
    <GatewayScope host={props.host}>
      <Bench {...props} />
    </GatewayScope>
  );
}

const lastTurn = (t: { turns: Turn[] }): Turn | undefined => t.turns[t.turns.length - 1];
const SIDES: Partial<Record<Scene["kind"], Side>> = { web: "web", desk: "desk" };

function Bench({ host, sessionId, person, cwd, owner, w, feet, drawKey, far, onSide }: StationProps) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const post = useRef<Post | null>(null);
  const zoom = useViewportStore((s) => zoomStep(s.transform[2]));
  const dark = useDarkTheme();
  const turn = useThreadSelector(sessionId, lastTurn);
  const writing = useWritingItems(sessionId);
  // 正跑着的那一条（并行的看最上面还没完的）：命令的输出一边跑一边推。
  const running = turn?.items.find((i) => i.kind === "tool" && i.status === "running")?.id ?? "";
  const output = useToolOutput(sessionId, running);
  const now = useMemo(() => nowOf(turn, writing, (id) => (id === running && output ? output.text : null), cwd), [turn, writing, running, output, cwd]);
  const [side, setSide] = useState<Side | null>(null);
  const [visible, setVisible] = useState(true);
  const tell = useRef(onSide);
  tell.current = onSide;

  useLayoutEffect(() => {
    const p = new Post(canvas.current!, person);
    post.current = p;
    p.onScene = (s) => setSide(SIDES[s.kind] ?? null);
    p.enter(drawKey);
    const io = new IntersectionObserver(([e]) => {
      p.visible = e.isIntersecting;
      setVisible(e.isIntersecting);
      if (p.visible) p.wake();
    });
    io.observe(canvas.current!);
    return () => {
      io.disconnect();
      p.leave();
      post.current = null;
    };
    // 换了东西由下面几个 effect 接着改，不重来。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  useLayoutEffect(() => {
    const p = post.current!;
    Object.assign(p, { person, dark, far, owner, host, sessionId });
    p.wake();
  }, [person, dark, far, owner, host, sessionId]);
  useLayoutEffect(() => post.current!.size(w, feet, zoom * (window.devicePixelRatio || 1)), [w, feet, zoom]);
  useLayoutEffect(() => post.current!.set(now), [now]);
  useEffect(() => tell.current?.(side), [side]);
  useEffect(() => () => tell.current?.(null), []);

  return (
    <>
      <canvas ref={canvas} aria-hidden="true" />
      {side && visible && !far && <ScreenFeed key={side} host={host} sessionId={sessionId} side={side} />}
    </>
  );
}
