// 「舷窗」：输入框里一枚会动的小窗，停一下或按住就地展开成星河滑杆，整个输入框跟着亮，松手缩回去。
// 这里管画布、动画和手势；选了哪一档经 onPick 交回组件。
//
// 每帧动的都直接写画布和 CSS 变量，不进 React。变量挂在输入框上（effort.css 用它们）：
// --effort-open 展开多少、--effort-rest 发送键平时染多少色、--effort-hi / --effort-lo 发送键的两头颜色。
//
// 省电：展开、拖动时满帧；收起后小窗约 20 帧，窗口失焦、滚出视野、减少动效时停表。
// 高档位留在边上的余光是停住的一帧，明暗起伏交给 CSS。

import type { EffortStop } from "../../dock/effort";
import { aura, nudge, rimOf, river, tone, type Rim } from "./paint";
import { Slide, clamp, mix } from "./slide";

/** 小窗和展开后的高、展开后最宽、滑块圆心离两头多远。 */
const REST_H = 28;
const OPEN_H = 40;
const WIDE = 336;
const PAD = 24;
/** 画布比图形大一圈：光晕、炸开的光点要画到外面。 */
const BLEED = 44;
const RIM_BLEED = 60;
/** 鼠标停这么久才展开：从旁边路过不弹。 */
const DWELL = 140;
/** 选完之后多久收起；只是看看没选，鼠标一走就收。 */
const LINGER = 1.2;
const LEAVE = 0.2;

const reduced = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

export interface PortholeParts {
  /** 占位的那一格（大小不变）；`orb` 从它的右边往左展开。 */
  slot: HTMLElement;
  orb: HTMLElement;
  canvas: HTMLCanvasElement;
  tag: HTMLElement;
}

/** 输入框的光：`soft` 由 CSS 糊开，`crisp` 是边线。`still` 记着停住的那一帧是按什么画的，没变就不重画。 */
interface Light {
  box: HTMLElement;
  soft: CanvasRenderingContext2D;
  crisp: CanvasRenderingContext2D;
  rim: Rim;
  still: string;
}

function lightOn(root: HTMLElement): Light {
  const box = document.createElement("div");
  box.className = "effort-aura";
  box.setAttribute("aria-hidden", "true");
  const [soft, crisp] = ["effort-soft", "effort-crisp"].map((name) => {
    const canvas = document.createElement("canvas");
    canvas.className = name;
    box.append(canvas);
    return canvas.getContext("2d")!;
  });
  root.prepend(box);
  return { box, soft, crisp, rim: rimOf(1, 1, 0), still: "" };
}

export class Porthole {
  private readonly slide: Slide;
  private readonly x: CanvasRenderingContext2D;
  private readonly root: HTMLElement | null;
  private readonly bar: HTMLElement | null;
  private readonly read = document.createElement("div");
  private readonly name = document.createElement("span");
  private readonly say = document.createElement("span");
  private light: Light | null = null;
  private readonly undo: (() => void)[] = [];

  private open = 0;
  private openVel = 0;
  private run = 0;
  /** 展开后多宽、右边再往外伸多少（盖过麦克风，贴到发送键旁边）。 */
  private wide = WIDE;
  private reach = 0;

  private hover = false;
  private pinned = false;
  /** 选完了：鼠标还停在上面也照样收，动一动又算在用。 */
  private settled = false;
  private until = 0;
  private dwell = 0;
  private from: { x: number; y: number; ready: boolean; moved: boolean } | null = null;
  /** 选定时指针在哪。画面一变浏览器会补发一次移动，不能当成人动了鼠标。 */
  private settledAt: [number, number] = [0, 0];

  /** 最近两次按下时是不是已经展开。 */
  private readies: [boolean, boolean] = [false, false];

  private frame = 0;
  private timer = 0;
  private last = 0;
  private visible = true;
  private shown = "";
  /** 写在输入框上的 CSS 变量现在的值。 */
  private readonly vars = new Map<string, string>();
  dark = false;

  constructor(
    private readonly parts: PortholeParts,
    private stops: EffortStop[],
    index: number,
    private home: number,
    private readonly onPick: (index: number) => void,
    /** 按住 / 钉住时占一层 Esc。 */
    private readonly onHold: (on: boolean) => void,
  ) {
    this.slide = new Slide(
      stops.map((s) => s.heat),
      index,
    );
    this.root = parts.slot.closest<HTMLElement>("[data-composer]");
    this.bar = parts.slot.closest<HTMLElement>("[data-effort-bar]");
    const { canvas } = parts;
    const dpr = Math.min(3, Math.max(2, window.devicePixelRatio || 1));
    canvas.width = (WIDE + BLEED * 2) * dpr;
    canvas.height = (OPEN_H + BLEED * 2) * dpr;
    canvas.style.cssText = `width:${WIDE + BLEED * 2}px;height:${OPEN_H + BLEED * 2}px;right:${-BLEED}px;top:${-BLEED}px`;
    this.x = canvas.getContext("2d")!;
    this.x.scale(dpr, dpr);

    this.read.className = "effort-read";
    this.read.setAttribute("aria-hidden", "true");
    this.name.className = "effort-name";
    this.say.className = "effort-say";
    this.read.append(this.name, this.say);
    this.bar?.append(this.read);

    const io = new IntersectionObserver(([e]) => {
      this.visible = e.isIntersecting;
      this.wake();
    });
    io.observe(parts.slot);
    this.undo.push(() => io.disconnect());
    if (this.root) {
      const ro = new ResizeObserver(() => this.resized());
      ro.observe(this.root);
      this.undo.push(() => ro.disconnect());
    }
    const on = (target: EventTarget, type: string, run: (e: never) => void, opt?: AddEventListenerOptions) => {
      target.addEventListener(type, run as EventListener, opt);
      this.undo.push(() => target.removeEventListener(type, run as EventListener, opt));
    };
    on(window, "focus", () => this.wake());
    on(document, "visibilitychange", () => this.wake());
    on(window, "pointerdown", (e: PointerEvent) => !parts.orb.contains(e.target as Node) && this.close(), { capture: true });
    on(parts.orb, "pointerenter", this.enter);
    on(parts.orb, "pointerleave", this.leave);
    on(parts.orb, "pointerdown", this.down);
    on(parts.orb, "pointermove", this.move);
    on(parts.orb, "pointerup", () => this.release(true));
    on(parts.orb, "pointercancel", () => this.release(false));
    this.wake();
  }

  /** 档位变了（切模型）、别处改了强度、换了深浅色。正拖着就不动它。 */
  update(stops: EffortStop[], index: number, home: number, dark: boolean) {
    const same = stops.length === this.stops.length && stops.every((s, i) => s.id === this.stops[i].id);
    this.stops = stops;
    this.home = home;
    this.dark = dark;
    if (!same) this.slide.reset(stops.map((s) => s.heat), index);
    else if (!this.slide.held && Math.round(this.slide.to) !== index) this.slide.go(index);
    this.wake();
  }

  /** 键盘走到某一格：展开着给人看，过一会儿自己收。 */
  show(index: number) {
    this.slide.go(index);
    this.settle();
  }

  /** 收起。正拖着就放弃这次，回到 `index`。 */
  cancel(index: number) {
    this.from = null;
    this.slide.held = false;
    this.slide.go(index);
    this.close();
  }

  /** 双击算不算「回默认」：两下都点在展开的滑杆上才算；想点开、手快点了两下不算。 */
  get twice(): boolean {
    return this.readies[0] && this.readies[1];
  }

  close() {
    if (this.slide.held) return;
    window.clearTimeout(this.dwell);
    this.hover = this.pinned = false;
    this.until = 0;
    this.onHold(false);
    this.wake();
  }

  dispose() {
    cancelAnimationFrame(this.frame);
    window.clearTimeout(this.timer);
    window.clearTimeout(this.dwell);
    for (const run of this.undo) run();
    this.read.remove();
    this.light?.box.remove();
    if (!this.root) return;
    delete this.root.dataset.effortOpen;
    for (const name of this.vars.keys()) this.root.style.removeProperty(`--effort-${name}`);
  }

  // ---- 手势 ----

  private readonly enter = (e: PointerEvent) => {
    // 按着键划过来的是在选文字、拖东西。
    if (e.pointerType !== "mouse" || e.buttons) return;
    window.clearTimeout(this.dwell);
    this.dwell = window.setTimeout(() => {
      this.hover = true;
      this.settled = false;
      this.wake();
    }, DWELL);
  };

  private readonly leave = (e: PointerEvent) => {
    window.clearTimeout(this.dwell);
    if (this.slide.held || e.pointerType !== "mouse") return;
    // 只是路过、还没展开：什么都不发生。
    if (this.hover || this.pinned) this.until = Math.max(this.until, this.now() + LEAVE);
    this.hover = false;
    if (this.pinned) {
      this.pinned = false;
      this.onHold(false);
    }
    this.wake();
  };

  private readonly down = (e: PointerEvent) => {
    if (e.button !== 0) return;
    // 不抢输入框的焦点：调完接着打字。
    e.preventDefault();
    window.clearTimeout(this.dwell);
    this.parts.orb.setPointerCapture(e.pointerId);
    const ready = this.open > 0.6;
    this.from = { x: e.clientX, y: e.clientY, ready, moved: false };
    this.readies = [this.readies[1], ready];
    this.settledAt = [e.clientX, e.clientY];
    this.slide.held = true;
    this.onHold(true);
    if (ready) this.slide.drag(this.at(e));
    this.wake();
  };

  private readonly move = (e: PointerEvent) => {
    if (!this.from) {
      if (this.settled && Math.hypot(e.clientX - this.settledAt[0], e.clientY - this.settledAt[1]) > 6) this.settled = false;
      return;
    }
    if (!this.from.moved && Math.abs(e.clientX - this.from.x) < 3) return;
    this.from.moved = true;
    this.settledAt = [e.clientX, e.clientY];
    // 小窗刚按下还没展开：等展开了滑块才跟手。
    if (this.open > 0.6) this.slide.drag(this.at(e));
    this.wake();
  };

  private release(done: boolean) {
    const from = this.from;
    if (!from) return;
    this.from = null;
    const index = this.slide.drop();
    if (done && (from.ready || from.moved)) {
      this.pinned = false;
      this.onHold(false);
      this.settle();
      this.onPick(index);
      return;
    }
    // 在小窗上点了一下：钉住，等着点某一格；点外面、Esc、鼠标走开就收。
    this.pinned = done;
    this.onHold(done);
    this.wake();
  }

  private settle() {
    this.settled = true;
    this.until = this.now() + LINGER;
    this.wake();
  }

  /** 指针在第几格。界面可能整体缩放过，按实际大小换算。 */
  private at(e: PointerEvent): number {
    const r = this.parts.orb.getBoundingClientRect();
    const k = r.width / this.parts.orb.offsetWidth || 1;
    return (((e.clientX - r.right) / k + this.wide - PAD) / (this.wide - PAD * 2)) * this.slide.last;
  }

  // ---- 动画 ----

  private now(): number {
    return performance.now() / 1000;
  }

  wake() {
    if (this.frame) return;
    window.clearTimeout(this.timer);
    this.last = 0;
    this.frame = requestAnimationFrame(this.tick);
  }

  private readonly tick = (ms: number) => {
    this.frame = 0;
    const calm = reduced();
    const now = this.now();
    const dt = this.last ? Math.min(0.034, (ms - this.last) / 1000) : 1 / 60;
    this.last = ms;
    const s = this.slide;

    if (this.open < 0.01) this.measure();
    const want = s.held || this.pinned || (this.hover && !this.settled) || now < this.until ? 1 : 0;
    let moving: boolean;
    if (calm) {
      s.jump();
      this.open = want;
      moving = false;
    } else {
      moving = s.step(dt, now);
      this.openVel += ((want - this.open) * 190 - this.openVel * 23) * dt;
      this.open = clamp(this.open + this.openVel * dt, 0, 1.03);
      if (Math.abs(want - this.open) < 0.003 && Math.abs(this.openVel) < 0.03) {
        this.open = want;
        this.openVel = 0;
      }
      this.run += dt * (6 + 420 * s.heat ** 3) * mix(0.3, 1, clamp(this.open));
    }
    this.draw(calm ? 0 : now);

    const busy = moving || want > 0 || this.open > 0;
    if (busy && !calm) this.frame = requestAnimationFrame(this.tick);
    else if (now < this.until) this.timer = window.setTimeout(() => this.wake(), (this.until - now) * 1000 + 10);
    else if (!calm && this.visible && !document.hidden && document.hasFocus())
      this.timer = window.setTimeout(() => (this.frame = requestAnimationFrame(this.tick)), 40);
  };

  private measure() {
    const { slot } = this.parts;
    const row = slot.parentElement;
    const send = row?.lastElementChild;
    const bar = this.bar;
    if (!bar || !(send instanceof HTMLElement) || send === slot) return;
    const k = slot.getBoundingClientRect().width / slot.offsetWidth || 1;
    this.reach = Math.max(0, (send.getBoundingClientRect().left - slot.getBoundingClientRect().right) / k - 8);
    const room = bar.offsetWidth - send.offsetWidth - 8;
    // 左边留给档位名和说明；太窄就只留名字，滑杆也跟着短。
    const brief = room < 460;
    this.wide = clamp(room - (brief ? 64 : 200), 150, WIDE);
    this.read.toggleAttribute("data-brief", brief);
  }

  private resized() {
    if (this.light) this.fit(this.light);
    this.wake();
  }

  /** 光跟着输入框的大小和圆角走。 */
  private fit(light: Light) {
    const root = this.root!;
    const rim = rimOf(root.offsetWidth, root.offsetHeight, parseFloat(getComputedStyle(root).borderTopLeftRadius) || 0);
    light.rim = rim;
    light.still = "";
    const [w, h] = [rim.w + RIM_BLEED * 2, rim.h + RIM_BLEED * 2];
    // 柔光反正要糊开，一倍像素够了。
    for (const [x, dpr] of [[light.soft, 1], [light.crisp, Math.max(1, Math.min(2, window.devicePixelRatio || 1))]] as const) {
      x.canvas.width = w * dpr;
      x.canvas.height = h * dpr;
      x.canvas.style.width = `${w}px`;
      x.canvas.style.height = `${h}px`;
      x.setTransform(dpr, 0, 0, dpr, RIM_BLEED * dpr, RIM_BLEED * dpr);
    }
  }

  private draw(t: number) {
    const s = this.slide;
    const { orb, tag } = this.parts;
    const heat = s.heat;
    const open = clamp(this.open);
    const rest = this.parts.slot.offsetWidth;
    const w = mix(rest, this.wide, this.open);
    const h = mix(REST_H, OPEN_H, open);
    orb.style.width = `${w}px`;
    orb.style.height = `${h}px`;
    orb.style.right = `${-this.reach * open}px`;

    const { x } = this;
    x.clearRect(0, 0, WIDE + BLEED * 2, OPEN_H + BLEED * 2);
    x.save();
    x.translate(BLEED + WIDE - w, BLEED);
    river(x, s, { w, h, pad: PAD, open: this.open, run: this.run, t, dark: this.dark, home: this.home });
    x.restore();

    const stop = this.stops[s.index] ?? this.stops[0];
    if (tag.textContent !== stop.name) tag.textContent = stop.name;
    tag.style.opacity = String(clamp(1 - open * 2.4));
    this.label(stop, heat, open);
    this.glow(t, heat, open);
  }

  /** 左下角的大字：换档时旧的虚化上去、新的清楚过来。 */
  private label(stop: EffortStop, heat: number, open: number) {
    this.read.style.opacity = String(clamp(open * 1.6 - 0.6));
    if (open <= 0) return;
    this.name.style.color = tone(heat);
    if (this.shown === stop.id && this.name.childElementCount) return;
    this.shown = stop.id;
    const old = this.name.lastElementChild;
    if (old) {
      old.className = "effort-out";
      window.setTimeout(() => old.remove(), 240);
    }
    const next = document.createElement("b");
    next.textContent = stop.name;
    this.name.append(next);
    this.name.style.width = `${next.offsetWidth}px`;
    this.say.textContent = stop.say;
  }

  private glow(t: number, heat: number, open: number) {
    const { root } = this;
    if (!root) return;
    if (open > 0) root.dataset.effortOpen = "";
    else delete root.dataset.effortOpen;
    this.set("open", open.toFixed(3));
    // 默认和「关」不染发送键：灰蓝的发送键像是按不了。
    this.set("rest", clamp((heat - 0.12) / 0.08).toFixed(3));
    this.set("hi", tone(nudge(heat, 0.12)));
    this.set("lo", tone(nudge(heat, -0.1)));
    if (open > 0) {
      this.set("ring", `0 0 ${(6 + 26 * heat) * open}px ${tone(heat, clamp(0.25 + 0.6 * heat))}, 0 0 0 ${(1 + 3 * heat) * open}px ${tone(heat, 0.18)}`);
      this.set("beat", (1 + (0.1 * heat + 0.03 * heat * Math.sin(t * 9)) * open).toFixed(3));
    }

    // 收起后「极高」往上在边上留一点余光。
    const power = mix(0.34 * clamp((heat - 0.75) / 0.2), 1, open);
    if (power < 0.01) {
      this.light?.box.remove();
      this.light = null;
      return;
    }
    if (!this.light) this.fit((this.light = lightOn(root)));
    const { soft, crisp, rim } = this.light;
    const still = open > 0 ? "" : `${heat} ${this.dark}`;
    if (still && still === this.light.still) return;
    this.light.still = still;
    for (const x of [soft, crisp]) x.clearRect(-RIM_BLEED, -RIM_BLEED, rim.w + RIM_BLEED * 2, rim.h + RIM_BLEED * 2);
    aura(soft, crisp, rim, heat, { t, power, dots: open, dark: this.dark });
  }

  /** 变量没变就不写：平时一秒二十帧，写一次浏览器就要重算一遍输入框的样式。 */
  private set(name: string, value: string) {
    if (this.vars.get(name) === value) return;
    this.vars.set(name, value);
    this.root?.style.setProperty(`--effort-${name}`, value);
  }
}
