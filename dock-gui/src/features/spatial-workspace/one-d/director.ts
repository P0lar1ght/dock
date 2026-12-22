// 1D 舞台的调度：右边的卡、连着的箭头、左边的小人都是「跟着对话流里某一行走」的东西，
// 位置每帧在这里算、直接写到 DOM，不经 React（React 只管里面写什么）。
//
// - 登记：动作行 / 依据（row + card）、正文和思考（anchor）；
// - 量：内容高度变了、卡片高度变了、折叠了，标脏；下一帧一次量完（只读 offsetTop，不受变换影响）；
// - 走：一个 rAF 循环。有东西在动就每帧画；只剩「在做」的抖动时按 BOIL_FPS 画；都停了就停下来；
// - 行自己移动（上面补了更早的轮次、折叠动画）时卡片立刻跟上，只有「错开」的那一截是慢慢滑的；
// - 减少动效：直接到位，不抖、不走。

import { ex, INK } from "../theme";
import { seedOf } from "../rough";
import { arrowHead, boilAt, boxPath, clamp, easeOut, mix, stroke, wobble } from "./ink";
import { figureSvg, gait, mixPose, POSE, type Face, type Pose, type PoseName, type Prop } from "./figure";
import { placeCards, type StageLayout } from "./place";
import { reducedMotion } from "../pen";

export interface Mark {
  /** 画在正文底下的荧光线（相对内容左上角）。 */
  x0: number;
  x1: number;
  y: number;
}
export interface Spot {
  /** 相对内容顶部：这一行的中线。 */
  y: number;
  /** 折起来了：卡片跟着收进「用时」那一行（`y` 是那一行的位置）。 */
  folded: boolean;
  marks?: Mark[];
}

interface Card {
  id: string;
  el: HTMLElement;
  frame: SVGElement;
  /** 这张卡对着哪；量不到（还没排版）回 `null`。 */
  spot: () => Spot | null;
  /** 卡里内容的大小（目标）。 */
  w: number;
  h: number;
  tone: string;
  /** 在做：线条抖。 */
  live: boolean;
  dashed: boolean;
  seed: number;
  /** 画出来的进度：刚发生的从 0 起，历史里的直接是 1。 */
  born: number;
  /** 抖一下（批准盖章、跑挂了）的开始时刻。 */
  shake: number;
  // 量出来的
  at: Spot | null;
  target: number;
  // 现在的
  y: number;
  width: number;
  height: number;
  show: number;
  key: string;
}

export interface Cast {
  /** 站在谁旁边（动作行的 id、正文 / 思考的 id）；`null` = 没地方站，不画。 */
  at: string | null;
  pose: PoseName;
  face: Face;
  prop: Prop;
  /** 在干活：线条抖、会眨眼。 */
  busy: boolean;
  /** 头顶一个问号（等你）。 */
  asking: boolean;
}

interface Kid {
  /** 0 = 在大人旁边，1 = 在卡片边上。 */
  p: number;
  to: 0 | 1;
  /** 那一行的中线、那张卡标题的中线（卡被错开时两个不一样）。 */
  y: number;
  cardY: number;
  busy: boolean;
  done: boolean;
}

const IDLE: Cast = { at: null, pose: "stand", face: "ok", prop: "", busy: false, asking: false };
/** 卡片标题那一行的中线离卡片上沿多远：箭头指这里。 */
export const CARD_HEAD = 17;
/** 小人脚底离它那一行的中线多远。 */
const FEET = 46;
/** 每一步追上目标的快慢（秒）：越小越快。 */
const FOLLOW = { card: 0.075, height: 0.07, walk: 0.16, pose: 0.09 };
/** 做完了还展开着的卡最多几张。 */
const OPEN_MAX = 3;
const DRAW_S = 0.45;
const KID_S = 1.3;

export class Director {
  layout: StageLayout;
  /** 内容（卡片、箭头的坐标系）和滚动区。 */
  private content: HTMLElement | null = null;
  private ink: SVGElement | null = null;
  private folk: SVGElement | null = null;
  private cloud: HTMLElement | null = null;
  private cards = new Map<string, Card>();
  private anchors = new Map<string, HTMLElement>();
  private kids = new Map<string, Kid>();
  private cast: Cast = IDLE;
  /** 内容末尾那截留白（Transcript 的 .od-tail），和现在为了放下卡片多撑了多少。 */
  private tail: HTMLElement | null = null;
  private extra = 0;
  private dirty = true;
  private raf = 0;
  private last = 0;
  private lastPaint = 0;
  // 小人
  private figY = -1;
  private figTo = -1;
  private speed = 0;
  private pose: Pose = POSE.stand;
  private phase = 0;
  private folkKey = "";
  private inkKey = "";
  private listeners = new Set<() => void>();
  /** 最新发生的那次动作：在下一次之前它的卡一直展开。 */
  latest: string | null = null;
  /** 最近几次动作：做完停一会儿再收的只有这几张，一口气跑一串时前面的先收，不把后面的顶出屏幕。 */
  private recent: string[] = [];
  /** 滚动区里 TODO 那张纸的下沿（视口坐标，相对滚动区）：云朵别压在它上面。 */
  sheetBottom = 0;
  private observer: ResizeObserver;
  /** 开合动画还没停：每帧重量一次。 */
  private settleUntil = 0;

  constructor(layout: StageLayout) {
    this.layout = layout;
    this.observer = new ResizeObserver(() => this.invalidate());
  }

  // ---- 登记 ----

  mount(parts: { content: HTMLElement; ink: SVGElement; folk: SVGElement; cloud: HTMLElement | null }) {
    this.content = parts.content;
    this.ink = parts.ink;
    this.folk = parts.folk;
    this.cloud = parts.cloud;
    this.tail = parts.content.querySelector<HTMLElement>(".od-tail");
    this.extra = 0;
    this.observer.observe(parts.content);
    this.inkKey = this.folkKey = "";
    this.invalidate();
    return () => {
      this.observer.disconnect();
      cancelAnimationFrame(this.raf);
      this.raf = 0;
      this.content = this.ink = this.folk = this.cloud = this.tail = null;
    };
  }

  setLayout(layout: StageLayout) {
    if (this.layout === layout) return;
    this.layout = layout;
    this.invalidate();
  }

  /** 内容里一个元素的上沿，相对内容顶部（只走 offsetTop：开场的放大、进场动画不影响）。 */
  topOf(el: HTMLElement): number {
    let y = 0;
    let at: HTMLElement | null = el;
    while (at && at !== this.content) {
      y += at.offsetTop;
      at = at.offsetParent as HTMLElement | null;
    }
    return at ? y : -1;
  }

  /** 一行所在的折叠区收起了：回那个折叠区的上沿。 */
  foldOf(el: HTMLElement): number | null {
    const fold = el.closest<HTMLElement>('.fold[data-open="false"]');
    return fold ? this.topOf(fold) : null;
  }

  addCard(id: string, el: HTMLElement, frame: SVGElement, spot: () => Spot | null, fresh: boolean): () => void {
    const card: Card = {
      id,
      el,
      frame,
      spot,
      w: 0,
      h: 0,
      tone: INK,
      live: false,
      dashed: false,
      seed: seedOf(id) % 9973,
      born: fresh && !reducedMotion() ? performance.now() : 0,
      shake: 0,
      at: null,
      target: 0,
      y: -1,
      width: 0,
      height: 0,
      show: 0,
      key: "",
    };
    this.cards.set(id, card);
    this.invalidate();
    return () => {
      if (this.cards.get(id) === card) this.cards.delete(id);
      this.invalidate();
    };
  }

  setCard(id: string, patch: Partial<Pick<Card, "w" | "h" | "tone" | "live" | "dashed">>) {
    const card = this.cards.get(id);
    if (!card) return;
    Object.assign(card, patch);
    this.invalidate();
  }

  shakeCard(id: string) {
    const card = this.cards.get(id);
    if (card && !reducedMotion()) card.shake = performance.now();
    this.wake();
  }

  addAnchor(id: string, el: HTMLElement): () => void {
    this.anchors.set(id, el);
    this.invalidate();
    return () => {
      if (this.anchors.get(id) === el) this.anchors.delete(id);
      this.invalidate();
    };
  }
  anchorOf = (id: string) => this.anchors.get(id) ?? null;

  /** 派出去的子代理：`out` 走到卡片边上，`back` 拿着结果走回来。历史里的不走。 */
  sendKid(id: string, state: "out" | "back" | "gone", walk: boolean) {
    const kid = this.kids.get(id);
    if (state === "gone") {
      if (this.kids.delete(id)) this.wake();
      return;
    }
    if (!kid) {
      if (state === "back") return;
      this.kids.set(id, { p: walk && !reducedMotion() ? 0 : 1, to: 1, y: 0, cardY: 0, busy: true, done: false });
    } else if (state === "back" && !kid.done) {
      kid.done = true;
      kid.busy = false;
      kid.to = 0;
      if (reducedMotion()) this.kids.delete(id);
    }
    this.wake();
  }

  setCast(cast: Cast) {
    const c = this.cast;
    if (c.at === cast.at && c.pose === cast.pose && c.face === cast.face && c.prop === cast.prop && c.busy === cast.busy && c.asking === cast.asking) return;
    this.cast = cast;
    this.invalidate();
  }

  // ---- 谁是最新的动作 ----

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  setLatest(id: string | null) {
    if (this.latest === id) return;
    this.latest = id;
    if (id) this.recent = [...this.recent.filter((r) => r !== id), id].slice(-OPEN_MAX);
    for (const fn of this.listeners) fn();
  }

  isRecent = (id: string) => this.recent.includes(id);

  // ---- 循环 ----

  /** 位置要重量。 */
  invalidate() {
    this.dirty = true;
    this.wake();
  }

  /** 开合动画期间每帧都重量（折叠区的高度在变，内容的高度未必变）。 */
  settle(ms: number) {
    this.settleUntil = Math.max(this.settleUntil, performance.now() + ms);
    this.invalidate();
  }

  private wake() {
    if (this.raf || !this.content) return;
    this.last = performance.now();
    this.raf = requestAnimationFrame(this.frame);
  }

  private frame = (now: number) => {
    this.raf = 0;
    if (!this.content) return;
    const dt = Math.min(0.05, Math.max(0, (now - this.last) / 1000));
    this.last = now;
    const still = reducedMotion();
    if (now < this.settleUntil) this.dirty = true;
    if (this.dirty) this.measure();
    let moving = this.stepCards(dt, now, still);
    moving = this.stepFolk(dt, still) || moving;
    const busy = !still && (this.cast.busy || [...this.cards.values()].some((c) => c.live && c.show > 0));
    // 只剩抖动时不用每帧画：小人呼吸、眨眼 30 帧足够。
    if (moving || !busy || now - this.lastPaint >= 32) {
      this.paintCards(now, still);
      this.paintFolk(now, still);
      this.lastPaint = now;
    }
    if (moving || busy || now < this.settleUntil) this.raf = requestAnimationFrame(this.frame);
  };

  private measure() {
    this.dirty = false;
    const boxes: { id: string; want: number; h: number }[] = [];
    for (const card of this.cards.values()) {
      const was = card.at;
      card.at = card.h > 0 ? card.spot() : null;
      if (!card.at) {
        card.y = -1;
        continue;
      }
      // 行自己挪了（上面补了轮次、折叠在动）：卡片立刻跟着，不慢慢滑过去。
      if (was && !was.folded && !card.at.folded && card.y >= 0) card.y += card.at.y - was.y;
      if (card.at.folded) card.target = card.at.y - CARD_HEAD;
      else boxes.push({ id: card.id, want: card.at.y - CARD_HEAD, h: card.h });
    }
    const { at: placed, extra } = placeCards(boxes, this.content!.offsetHeight - this.extra - 4);
    if (extra !== this.extra && this.tail) {
      this.extra = extra;
      this.tail.style.marginBottom = extra ? `${extra}px` : "";
    }
    for (const card of this.cards.values()) {
      const y = placed.get(card.id);
      if (y !== undefined) card.target = y;
    }
    // 刚发出去、还什么都没有：站在这一轮（轮次根节点）旁边。
    const el = this.cast.at ? (this.anchors.get(this.cast.at) ?? this.content!.querySelector<HTMLElement>(`[data-nav-turn="${CSS.escape(this.cast.at)}"]`)) : null;
    if (el) {
      const top = this.topOf(el);
      // 长的一段（正文）站在末尾那一行旁边：它正写到那里。
      if (top >= 0) this.figTo = this.foldOf(el) ?? (el.offsetHeight > 60 ? top + el.offsetHeight - 14 : top + Math.min(el.offsetHeight / 2, 16));
    }
  }

  private stepCards(dt: number, now: number, still: boolean): boolean {
    let moving = false;
    const near = (cur: number, to: number, tau: number) => {
      const v = still ? to : to + (cur - to) * Math.exp(-dt / tau);
      return Math.abs(v - to) < 0.4 ? to : v;
    };
    for (const card of this.cards.values()) {
      if (!card.at) continue;
      if (card.y < 0) card.y = card.target;
      if (card.height === 0) {
        card.width = card.w;
        card.height = card.h;
      }
      const show = card.at.folded ? 0 : 1;
      // 第一次画（key 还空着）直接在那儿：刚发生的由 born 管着慢慢亮（见 paintCards）。
      if (still || card.key === "") card.show = show;
      else card.show = clamp(card.show + (dt / 0.28) * (show ? 1 : -1));
      card.y = near(card.y, card.target, FOLLOW.card);
      card.width = near(card.width, card.w, FOLLOW.height);
      card.height = near(card.height, card.h, FOLLOW.height);
      const drawing = card.born > 0 && now - card.born < (DRAW_S + 0.3) * 1000;
      if (card.y !== card.target || card.width !== card.w || card.height !== card.h || card.show !== show || drawing || now - card.shake < 400) moving = true;
    }
    return moving;
  }

  private paintCards(now: number, still: boolean) {
    const { col, card: box } = this.layout;
    const x0 = col.w + box.gap;
    let ink = "";
    for (const card of this.cards.values()) {
      const s = card.el.style;
      if (!card.at || card.show <= 0) {
        // 看不见的也算进滚动区的长度：缩成零，不在底下撑出一截空白。
        if (card.key !== "-") {
          s.visibility = "hidden";
          s.transform = "";
          s.height = "0px";
          card.frame.innerHTML = "";
          card.key = "-";
        }
        continue;
      }
      const age = card.born > 0 ? (now - card.born) / 1000 : 9;
      const arrow = easeOut(clamp(age / 0.25));
      const draw = clamp((age - 0.12) / DRAW_S);
      const boil = boilAt(now, still || !card.live);
      const q = clamp((now - card.shake) / 380);
      const dx = card.shake > 0 && q < 1 ? Math.sin(q * 40) * 4 * (1 - q) : 0;
      const show = easeOut(card.show);
      // 收进「用时」那一行：往左上缩过去。
      const x = card.at.folded ? mix(60, x0, show) : x0;
      const key = `${card.y.toFixed(1)}|${card.width.toFixed(1)}|${card.height.toFixed(1)}|${show.toFixed(2)}|${draw.toFixed(2)}|${boil}|${dx.toFixed(1)}|${card.tone}|${card.dashed}|${x}`;
      if (key !== card.key) {
        card.key = key;
        s.visibility = "visible";
        s.opacity = String(Math.min(show, clamp((age - 0.12) / 0.18)));
        s.transform = `translate(${(x + dx).toFixed(1)}px, ${card.y.toFixed(1)}px)${card.at.folded ? ` scale(${mix(0.2, 1, show).toFixed(3)})` : ""}`;
        s.width = `${card.width.toFixed(1)}px`;
        s.height = `${card.height.toFixed(1)}px`;
        card.frame.innerHTML = stroke(boxPath(card.width, card.height, 10, card.seed + boil, 1), draw, { color: card.tone, width: card.live ? 1.7 : 1.4, dash: card.dashed ? "6 5" : undefined });
      }
      if (card.at.folded) continue;
      const from = card.at.y;
      const to = card.y + CARD_HEAD;
      const seed = (card.seed % 50) + boil;
      const pen = { color: card.tone, width: 1.5 };
      const a = [col.w + 6, from] as const;
      const b = [x0 - 6, to] as const;
      ink += `<g opacity="${show.toFixed(2)}">${stroke(wobble([a, [a[0] + 14, from - 1], [b[0] - 16, to + 2], b], seed, 1.2), arrow, pen)}${arrow > 0.85 ? arrowHead(b[0], b[1], Math.atan2(to - from, 90) * 0.5, 3 + boil, pen) : ""}`;
      for (const [i, m] of (card.at.marks ?? []).entries()) {
        ink += stroke(wobble([[m.x0, m.y], [(m.x0 + m.x1) / 2, m.y + 1.4], [m.x1, m.y - 0.6]], card.seed + i, 1.6), clamp(age / 0.35), { color: card.tone, width: 3.2 }).replace("<path", '<path opacity=".5"');
      }
      ink += "</g>";
    }
    if (ink !== this.inkKey && this.ink) this.ink.innerHTML = this.inkKey = ink;
  }

  private stepFolk(dt: number, still: boolean): boolean {
    let moving = false;
    if (this.layout.mode !== "full" || this.figTo < 0) return false;
    const to = this.figTo + FEET;
    if (this.figY < 0 || still) this.figY = to;
    const was = this.figY;
    // 走过去：离得远走得快，但不会瞬移。
    const next = to + (was - to) * Math.exp(-dt / FOLLOW.walk);
    this.figY = Math.abs(next - to) < 0.5 ? to : next;
    this.speed = dt > 0 ? Math.abs(this.figY - was) / dt : 0;
    const goal = POSE[this.cast.pose];
    if (still) this.pose = goal;
    else if (this.pose !== goal) {
      this.pose = mixPose(this.pose, goal, 1 - Math.exp(-dt / FOLLOW.pose));
      if (this.pose.every((v, i) => Math.abs(v - goal[i]) < 0.6)) this.pose = goal;
      moving = true;
    }
    if (this.figY !== to) moving = true;
    this.phase += dt * 15;
    for (const [id, kid] of this.kids) {
      const card = this.cards.get(id);
      if (card?.at) {
        kid.y = card.at.folded ? -1 : card.at.y;
        kid.cardY = card.y + CARD_HEAD;
      }
      if (kid.p !== kid.to) {
        kid.p = clamp(kid.p + (dt / KID_S) * (kid.to ? 1 : -1));
        moving = true;
      } else if (kid.to === 0) {
        this.kids.delete(id);
        moving = true;
      }
    }
    return moving;
  }

  private paintFolk(now: number, still: boolean) {
    const folk = this.folk;
    if (!folk) return;
    const { col, card } = this.layout;
    if (this.layout.mode !== "full" || this.figTo < 0) {
      if (this.folkKey !== "") folk.innerHTML = this.folkKey = "";
      return;
    }
    const t = still || !this.cast.busy ? 0 : now / 1000;
    const x = -58;
    const walk = still ? 0 : gait(this.speed);
    const busy = this.cast.busy || walk > 0.02;
    const seed = busy && !still ? boilAt(now) : 1;
    const breathe = Math.sin(t * 2.2) * 0.7 * (1 - walk);
    let g = `<g transform="translate(${x} ${(this.figY + breathe).toFixed(1)})">${figureSvg(this.pose, { face: this.cast.face, prop: walk > 0.5 ? "" : this.cast.prop, seed, walk, phase: this.phase, t })}</g>`;
    if (this.cast.asking) g += `<text x="${x - 5}" y="${(this.figY - 118 + Math.sin(t * 7) * 2.5).toFixed(1)}" class="sw-hand" font-size="30" fill="${ex("#f08c00")}">?</text>`;
    for (const kid of this.kids.values()) {
      if (kid.y < 0) continue;
      const far = col.w + card.gap - 22;
      const kx = mix(x + 14, far, kid.p);
      // 从大人脚边走上那一行，快到了再走到卡片跟前。
      const ky = mix(mix(this.figY, kid.y + 18, clamp(kid.p * 4)), kid.cardY + 18, easeOut(clamp((kid.p - 0.7) / 0.3)));
      const stepping = kid.p !== kid.to && !still;
      const back = kid.to === 0;
      // 走过的虚线贴着这一行的下沿；到了就淡掉，不留在字下面。
      const trail = clamp(kid.p * 8) * clamp((1 - kid.p) * 5);
      if (trail > 0.02) g += `<g opacity="${trail.toFixed(2)}">${stroke(wobble([[24, kid.y + 17], [(24 + kx) / 2, kid.y + 18.5], [Math.max(26, kx - 14), kid.y + 17]], 6, 1.4), 1, { color: ex("#a5d8ff"), width: 1.6, dash: "6 6" })}</g>`;
      const k = kid.busy && !still ? boilAt(now + 90) : 1;
      g += `<g opacity="${clamp(kid.p * 8).toFixed(2)}" transform="translate(${kx.toFixed(1)} ${ky.toFixed(1)}) scale(${back ? -0.5 : 0.5} .5)">${figureSvg(stepping ? POSE.stand : POSE.look, { face: "right", prop: back ? "note" : "", seed: k, walk: stepping ? 1 : 0, phase: this.phase * 1.1, t: still ? 0 : now / 1000 + 1, width: 3 })}</g>`;
    }
    if (g !== this.folkKey) folk.innerHTML = this.folkKey = g;
    if (this.cloud) this.placeCloud(x);
  }

  /** 云朵 / 气泡的右边贴着头；钉着的 TODO 在上面就让到它下面。 */
  private placeCloud(x: number) {
    const cloud = this.cloud!;
    const w = cloud.offsetWidth;
    const h = cloud.offsetHeight;
    if (!w) return;
    let y = this.figY - 88 - h / 2;
    const scroller = this.content?.parentElement;
    if (this.sheetBottom > 0 && scroller) y = Math.max(y, Math.min(scroller.scrollTop + this.sheetBottom + 10 - this.content!.offsetTop, this.figY - 70));
    cloud.style.transform = `translate(${x - 34 - w}px, ${y.toFixed(1)}px)`;
  }
}
