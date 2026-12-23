// 一个小人的画面：一张 canvas，跟着人走。画法是 dock-core/sketch 的手绘引擎（和画布、教程视频同一份），
// 这里只管大小、清晰度和深色。

import { actorAt, paint, reveal, type CastState, type Mark, type Pt } from "dock-core/sketch";

/** 人的坐标（脚底中点是原点、朝上是负、身高约 200）里，一张画面框住多大：够跳起来、够头顶冒东西、够放下桌子。 */
export const FRAME = { x: -104, y: -322, w: 252, h: 340 };
/** 深色底上人外面那一圈浅边（和画布 stage.ts 的 HALO 一样），轮廓才看得清。 */
export const HALO = { color: "#efe9dc", w: 3.4 };
const FONTS = { hand: 'Excalifont, Xiaolai, "Kaiti SC", cursive', code: '"Comic Shanns", Menlo, monospace' };

export class Sprite {
  readonly el: HTMLCanvasElement;
  private readonly ctx: CanvasRenderingContext2D | null;
  /** 1 倍的人画成多大（CSS 像素）。 */
  private k = 0;
  private res = 0;

  constructor(el: HTMLCanvasElement = document.createElement("canvas")) {
    this.el = el;
    this.ctx = el.getContext("2d");
    el.setAttribute("aria-hidden", "true");
    const s = el.style;
    s.position = "absolute";
    s.pointerEvents = "none";
  }

  /** `k` = 1 倍的人画成多大；`res` = 一个 CSS 像素画几个点（屏幕 × 画布缩放）。脚底中点落在元素的 (0, 0)。 */
  size(k: number, res: number): boolean {
    if (k === this.k && res === this.res) return false;
    const { el } = this;
    if (k !== this.k) {
      el.style.width = `${FRAME.w * k}px`;
      el.style.height = `${FRAME.h * k}px`;
      el.style.left = `${FRAME.x * k}px`;
      el.style.top = `${FRAME.y * k}px`;
      // 绕着脚底转、压扁。
      el.style.transformOrigin = `${-FRAME.x * k}px ${-FRAME.y * k}px`;
    }
    this.k = k;
    this.res = res;
    el.width = Math.round(FRAME.w * k * res);
    el.height = Math.round(FRAME.h * k * res);
    return true;
  }

  /** 画一张。`u` = 描到几成（0–1，笔正在把他画出来），回笔尖在哪（人的坐标）。 */
  draw(state: CastState, t: number, dark: boolean, u = 1): Pt | null {
    const { ctx, el } = this;
    if (!ctx || !el.width) return null;
    let marks: Mark[] = actorAt(state, t).marks;
    let tip: Pt | null = null;
    if (u < 1) ({ marks, tip } = reveal(marks, u));
    const s = this.k * this.res;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.clearRect(0, 0, el.width, el.height);
    ctx.setTransform(s, 0, 0, s, -FRAME.x * s, -FRAME.y * s);
    paint(ctx as never, marks, { fonts: FONTS, ...(dark ? { halo: HALO } : {}) });
    return tip;
  }
}

/** 说话时嘴怎么动：字在往外冒就张合，停了就闭上。 */
export class Voice {
  private len = -1;
  private at = -9;
  feed(len: number, t: number): void {
    if (this.len >= 0 && len > this.len) this.at = t;
    this.len = len;
  }
  /** 0–1；乘上 chatter 就是嘴张多大。 */
  level(t: number): number {
    return Math.max(0, Math.min(1, 1 - (t - this.at - 0.35) / 0.3));
  }
}
