// 动画：往 canvas 上画的几样基本功。画法是 dock-core/sketch 的手绘引擎，字是画布那套手写体；
// 深色主题按 theme.ts 的 `excalidrawDark` 换色，人和物件不换色、外面加一圈浅边（和 2D、1D 的小人一样）。

import { BOIL_FPS, INK, Pen, clamp, drawFx, drawProp, fxSeconds, mix, paint, propState, reveal, smooth, spring, type FxKind, type Mark, type Mood, type PropKind, type Pt } from "dock-core/sketch";
import { HALO } from "../folk/sprite";
import { excalidrawDark } from "../theme";

export const HAND = 'Excalifont, Xiaolai, "Kaiti SC", cursive';
export const CODE = '"Comic Shanns", Xiaolai, Menlo, monospace';
const FONTS = { hand: HAND, code: CODE };

/** `t` 在 a–b 里走到哪（0–1）；`ease` 两头慢；`pop` 弹一下。 */
export const part = (t: number, a: number, b: number): number => clamp((t - a) / (b - a || 1e-6));
export const ease = (t: number, a: number, b: number): number => smooth(part(t, a, b));
export const pop = (t: number, a: number, seconds = 0.6): number => (t < a ? 0 : spring((t - a) / seconds, 0.4));
/** 手绘线每秒换几次 seed。 */
export const boilSeed = (t: number, base = 1): number => base + (Math.floor(t * BOIL_FPS) % 4) * 11;

/** 走一段路：每个点是 [时刻, 横坐标]。 */
export type Path = [number, number][];
export function along(path: Path, t: number): number {
  if (t <= path[0][0]) return path[0][1];
  for (let i = 1; i < path.length; i++) {
    const [t1, x1] = path[i];
    const [t0, x0] = path[i - 1];
    if (t <= t1) return mix(x0, x1, smooth((t - t0) / (t1 - t0 || 1e-6)));
  }
  return path[path.length - 1][1];
}
/** 此刻走到哪、多快、迈到第几步。 */
export function gait(path: Path, t: number, k: number): { x: number; v: number; phase: number; amount: number } {
  const x = along(path, t);
  const v = (along(path, t + 0.04) - along(path, t - 0.04)) / 0.08;
  let dist = 0;
  for (let i = 1; i < path.length; i++) {
    if (t < path[i][0]) {
      dist += Math.abs(x - path[i - 1][1]);
      break;
    }
    dist += Math.abs(path[i][1] - path[i - 1][1]);
  }
  return { x, v, phase: dist / (24 * k), amount: clamp((Math.abs(v) - 60) / 160) };
}

export interface Box {
  k?: number;
  kx?: number;
  ky?: number;
  rot?: number;
  a?: number;
}
export interface Lettering {
  color?: string;
  font?: string;
  align?: CanvasTextAlign;
  a?: number;
}

const CLOSING = /^[，。、；：！？）」』”]/;
const HANGING = /[，。、；：！？）」』”]+$/;

/** 量过、截过、折过的字：字体到了要重来（`forget`）。 */
const fitted = new Map<string, string>();
const wrapped = new Map<string, string[]>();
const darker = new Map<string, string>();
const loaded = new Set<string>();

export class Brush {
  readonly ctx: CanvasRenderingContext2D;
  dark = false;
  /** 一个逻辑单位画几个点：影子的大小不跟着画布的变换走，自己乘。 */
  px = 1;

  constructor(ctx: CanvasRenderingContext2D) {
    this.ctx = ctx;
  }

  /** 纸面、线、字的颜色：深色主题换成 Excalidraw 深色里的样子。 */
  color = (hex: string): string => {
    if (!this.dark) return hex;
    let c = darker.get(hex);
    if (!c) darker.set(hex, (c = excalidrawDark(hex)));
    return c;
  };

  at(x: number, y: number, draw: () => void, o: Box = {}): void {
    const { ctx } = this;
    if (o.a !== undefined && o.a <= 0.003) return;
    ctx.save();
    ctx.translate(x, y);
    if (o.rot) ctx.rotate((o.rot * Math.PI) / 180);
    ctx.scale(o.kx ?? o.k ?? 1, o.ky ?? o.k ?? 1);
    if (o.a !== undefined) ctx.globalAlpha *= o.a;
    draw();
    ctx.restore();
  }

  /** 人和物件：原来的颜色。 */
  body(marks: readonly Mark[]): void {
    if (!this.dark) return paint(this.ctx as never, marks, { fonts: FONTS });
    // 浅边的粗细不跟着东西放大：教鞭、箱子放大好几倍，边还是那么细。
    const m = this.ctx.getTransform();
    const scale = Math.hypot(m.a, m.b) / this.px || 1;
    paint(this.ctx as never, marks, { fonts: FONTS, halo: { ...HALO, w: (HALO.w * 1.2) / Math.max(1, scale) } });
  }
  /** 人正被一笔笔画出来：描到 `u` 成，回笔尖在哪。 */
  reveal(marks: readonly Mark[], u: number): Pt | null {
    const part = reveal(marks, u);
    this.body(part.marks);
    return part.tip;
  }
  /** 纸、框、线：跟着主题。`u` = 描到几成，回笔尖在哪。 */
  pen(seed: number, draw: (p: Pen) => void, u = 1, w = 3, rough = 1): Pt | null {
    const p = new Pen(seed, w, rough);
    draw(p);
    const { marks, tip } = u < 1 ? reveal(p.marks, u) : { marks: p.marks, tip: null };
    paint(this.ctx as never, marks, { fonts: FONTS, color: this.color });
    return tip;
  }
  prop(kind: PropKind, t: number, o: { state?: string; level?: number; color?: string; mood?: Mood; seed?: number } = {}): void {
    const p = new Pen(o.seed ?? 3, 3, 1);
    drawProp(p, { kind, t, ...propState(kind, o.state, o.level), color: o.color, mood: o.mood });
    this.body(p.marks);
  }
  fx(kind: FxKind, t: number, from: number, x: number, y: number, r: number, seconds = fxSeconds(kind)): void {
    if (t < from || t > from + seconds) return;
    this.at(x, y, () => {
      const p = new Pen(boilSeed(t), 3, 1);
      drawFx(p, kind, (t - from) / seconds, t, r);
      paint(this.ctx as never, p.marks, { fonts: FONTS });
    });
  }

  text(str: string, x: number, y: number, size: number, o: Lettering = {}): void {
    const { ctx } = this;
    ctx.save();
    ctx.font = `${size}px ${o.font ?? HAND}`;
    ctx.fillStyle = this.color(o.color ?? INK);
    ctx.textAlign = o.align ?? "left";
    ctx.textBaseline = "middle";
    if (o.a !== undefined) ctx.globalAlpha *= o.a;
    ctx.fillText(str, x, y);
    ctx.restore();
  }
  measure(str: string, size: number, font = HAND): number {
    this.ctx.save();
    this.ctx.font = `${size}px ${font}`;
    const { width } = this.ctx.measureText(str);
    this.ctx.restore();
    return width;
  }
  /** 放得下多少写多少，截断的加「…」。 */
  fit(str: string, w: number, size: number, font = HAND): string {
    const key = `${Math.round(w)}|${size}|${font}|${str}`;
    let out = fitted.get(key);
    if (out !== undefined) return out;
    out = str;
    if (this.measure(str, size, font) > w) {
      let [a, b] = [0, str.length];
      while (a < b) {
        const m = (a + b + 1) >> 1;
        if (this.measure(`${str.slice(0, m)}…`, size, font) <= w) a = m;
        else b = m - 1;
      }
      out = `${str.slice(0, a)}…`;
    }
    fitted.set(key, out);
    return out;
  }
  /** 折行：中文逐字、英文按词，标点不放行首。 */
  wrap(str: string, w: number, size: number, max = 99): string[] {
    const key = `${Math.round(w)}|${size}|${max}|${str}`;
    let out = wrapped.get(key);
    if (out) return out;
    out = [];
    let line = "";
    for (const word of str.match(/[\w./:\-`(){}"'=]+|\s+|./gu) ?? []) {
      if (line && this.measure(line + word, size) > w && !CLOSING.test(word)) {
        out.push(line.trimEnd());
        line = word.trimStart();
      } else line += word;
      // 挂在行尾的标点可以伸出去一点。
      while (this.measure(line.replace(HANGING, ""), size) > w * 1.05) {
        let n = line.length - 1;
        while (n > 1 && this.measure(line.slice(0, n), size) > w) n--;
        out.push(line.slice(0, n));
        line = line.slice(n);
      }
    }
    if (line.trim()) out.push(line.trimEnd());
    if (out.length > max) out = [...out.slice(0, max - 1), `${out[max - 1].slice(0, -1)}…`];
    wrapped.set(key, out);
    return out;
  }

  /** 一块带软影子的底色（纸）。 */
  slab(x: number, y: number, w: number, h: number, fill: string, blur = 26, drop = 10): void {
    const { ctx } = this;
    ctx.save();
    ctx.shadowColor = this.dark ? "rgba(0,0,0,.5)" : "rgba(30,40,60,.13)";
    ctx.shadowBlur = blur * this.px;
    ctx.shadowOffsetY = drop * this.px;
    ctx.fillStyle = this.color(fill);
    ctx.fillRect(x, y, w, h);
    ctx.restore();
  }
  /** 荧光笔。 */
  marker(x: number, y: number, w: number, h: number, fill: string, a = 1): void {
    if (w <= 0) return;
    const { ctx } = this;
    ctx.save();
    ctx.globalAlpha *= a;
    ctx.fillStyle = this.color(fill);
    ctx.beginPath();
    ctx.roundRect(x, y, w, h, 8);
    ctx.fill();
    ctx.restore();
  }
  shadow(x: number, y: number, r: number, lift = 0): void {
    const { ctx } = this;
    ctx.save();
    ctx.fillStyle = this.dark ? "rgba(255,255,255,.07)" : "rgba(30,40,60,.09)";
    ctx.beginPath();
    ctx.ellipse(x, y + 3, r * (1 - Math.min(0.4, lift / 140)), 9, 0, 0, 7);
    ctx.fill();
    ctx.restore();
  }
}

/** 字体按用到的字下载（中文分了几百片）：新出现的字先要来，到了把量过的尺寸作废。 */
export function wantGlyphs(text: string): void {
  const fresh = [...new Set(text)].filter((c) => !loaded.has(c));
  if (!fresh.length) return;
  fresh.forEach((c) => loaded.add(c));
  const chars = fresh.join("");
  void Promise.all(["Excalifont", "Xiaolai", '"Comic Shanns"'].map((f) => document.fonts.load(`20px ${f}`, chars)))
    .catch(() => {})
    .then(() => {
      fitted.clear();
      wrapped.clear();
    });
}

/** 握笔的手放哪：在笔尖和胸口之间，绕开脸。坐标都是人自己的（脚底中点为原点）。 */
export function grip(tip: Pt, dir: 1 | -1, len: number): Pt {
  const [cx, cy] = [8 * dir, -112];
  const [dx, dy] = [tip[0] - cx, tip[1] - cy];
  const d = Math.hypot(dx, dy) || 1;
  const x = tip[0] - (dx / d) * len;
  const y = tip[1] - (dy / d) * len;
  if (y >= cy) return [x, y];
  return [dir > 0 ? Math.max(x, 58) : Math.min(x, -58), Math.max(y, -152)];
}
/** 手里的长家伙：从手到尖，长短按真实距离。 */
export function wield(b: Brush, t: number, kind: "pencil" | "pointer", tip: Pt, hand: Pt): void {
  const angle = (Math.atan2(hand[1] - tip[1], hand[0] - tip[0]) * 180) / Math.PI;
  const d = Math.hypot(hand[0] - tip[0], hand[1] - tip[1]);
  b.at(tip[0], tip[1], () => b.prop(kind, t), { k: d / (kind === "pencil" ? 64 : 102), rot: angle + 90 });
}
