// 画面上哪块在变：前后两帧缩成小图一比，变了的那一小块就是他刚动过的地方。
// 只用来决定「凑近看哪」，不当成他点在哪（可能是动画、广告自己在动）。
// 比较是纯函数，测试在 dock-gui/test/station.test.ts。

import type { Pt } from "dock-core/sketch";

/** 小图多大：够分出一个按钮，比一次几微秒。 */
export const GRID = { w: 48, h: 32 };
/** 一格的亮度差到这么多才算变了（JPEG 压缩的噪点不算）。 */
const DIFF = 18;

/** 两张小图（一格一个亮度）里变了的那块的中心（0–1）；没变、或者整页都换了，回 null。 */
export function changedAt(a: ArrayLike<number>, b: ArrayLike<number>, w = GRID.w, h = GRID.h): Pt | null {
  let [x0, y0, x1, y1, n] = [w, h, -1, -1, 0];
  for (let y = 0; y < h; y++)
    for (let x = 0; x < w; x++) {
      if (Math.abs(a[y * w + x] - b[y * w + x]) < DIFF) continue;
      n++;
      x0 = Math.min(x0, x);
      x1 = Math.max(x1, x);
      y0 = Math.min(y0, y);
      y1 = Math.max(y1, y);
    }
  if (!n) return null;
  // 换了一页、整屏滚动：没有「哪一块」可言。
  if (((x1 - x0 + 1) * (y1 - y0 + 1)) / (w * h) > 0.4) return null;
  return [(x0 + x1 + 1) / 2 / w, (y0 + y1 + 1) / 2 / h];
}

/** 隔多久看一眼、变了以后凑近多久（秒）。 */
const EVERY = 0.35;
const HOLD = 5;

export class Watch {
  private readonly small = document.createElement("canvas");
  private readonly ctx: CanvasRenderingContext2D | null;
  private prev: Float32Array | null = null;
  private of: HTMLImageElement | null = null;
  private last = -9;
  private at: Pt | null = null;
  private since = -9;

  constructor() {
    this.small.width = GRID.w;
    this.small.height = GRID.h;
    this.ctx = this.small.getContext("2d", { willReadFrequently: true });
  }
  /** 看一眼实时画面；回最近变过的那块在哪、什么时候变的。 */
  look(img: HTMLImageElement, t: number): { at: Pt; since: number } | null {
    if (img !== this.of) {
      this.of = img;
      this.prev = null;
      this.at = null;
    }
    if (this.ctx && t - this.last >= EVERY) {
      this.last = t;
      this.ctx.drawImage(img, 0, 0, GRID.w, GRID.h);
      const { data } = this.ctx.getImageData(0, 0, GRID.w, GRID.h);
      const now = new Float32Array(GRID.w * GRID.h);
      for (let i = 0; i < now.length; i++) now[i] = data[i * 4] * 0.3 + data[i * 4 + 1] * 0.59 + data[i * 4 + 2] * 0.11;
      const at = this.prev && changedAt(this.prev, now);
      if (at) {
        // 接着变的还在原来那一片：不重新推一遍镜头。
        if (!this.at || t - this.since > HOLD) this.since = t;
        this.at = at;
      }
      this.prev = now;
    }
    return this.at && t - this.since < HOLD ? { at: this.at, since: this.since } : null;
  }
}
