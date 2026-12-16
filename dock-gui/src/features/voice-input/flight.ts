// 飞字：识别出的字从声波的波峰吐出来，沿一条弧线飞进输入框里它该在的位置。
// 路上是乱码在翻，落地前定成真字；落地后淡掉（真字这时已经写进输入框）。
// 所有飞着的字挂在 body 下一层固定定位的层里（不在整窗 CSS zoom 里，坐标直接用视口像素），
// 一个 requestAnimationFrame 循环一起推。

import { randomGlyph } from "./glyphs";
import type { Landing } from "./caret";

interface Flyer {
  el: HTMLSpanElement;
  char: string;
  from: { x: number; y: number };
  ctrl: { x: number; y: number };
  to: { x: number; y: number };
  scale0: number;
  start: number;
  duration: number;
  swapped: number;
  settled: boolean;
}

/** 落地后淡出多久（毫秒）。 */
const SETTLE_MS = 180;

let layer: HTMLDivElement | null = null;
const flyers = new Set<Flyer>();
let raf = 0;

function ensureLayer(): HTMLDivElement {
  if (layer?.isConnected) return layer;
  layer = document.createElement("div");
  layer.setAttribute("aria-hidden", "true");
  Object.assign(layer.style, {
    position: "fixed",
    inset: "0",
    pointerEvents: "none",
    zIndex: "2147483000",
    overflow: "hidden",
  });
  document.body.appendChild(layer);
  return layer;
}

const ease = (t: number) => (t < 0.5 ? 4 * t * t * t : 1 - (-2 * t + 2) ** 3 / 2);

function tick(now: number) {
  for (const f of flyers) {
    const t = (now - f.start) / f.duration;
    if (t < 0) continue;
    if (t >= 1) {
      const out = (now - f.start - f.duration) / SETTLE_MS;
      f.el.textContent = f.char;
      f.el.style.transform = `translate(${f.to.x}px, ${f.to.y}px)`;
      f.el.style.opacity = String(Math.max(0, 1 - out));
      if (out >= 1) {
        f.el.remove();
        flyers.delete(f);
      }
      continue;
    }
    const e = ease(t);
    const u = 1 - e;
    // 二次贝塞尔：从波峰先往上抛，再落进输入框。
    const x = u * u * f.from.x + 2 * u * e * f.ctrl.x + e * e * f.to.x;
    const y = u * u * f.from.y + 2 * u * e * f.ctrl.y + e * e * f.to.y;
    const scale = f.scale0 + (1 - f.scale0) * e;
    f.el.style.transform = `translate(${x}px, ${y}px) scale(${scale})`;
    f.el.style.opacity = String(Math.min(1, t / 0.12));
    if (t < 0.6) {
      if (now - f.swapped > 50) {
        f.el.textContent = randomGlyph();
        f.swapped = now;
      }
    } else if (!f.settled) {
      f.el.textContent = f.char;
      f.settled = true;
    }
  }
  raf = flyers.size > 0 ? window.requestAnimationFrame(tick) : 0;
}

export interface FlightOptions {
  /** 起飞前等多久（毫秒，一串字错开）。 */
  delay: number;
  duration: number;
  dark: boolean;
  /** 起飞时的字号（视口像素，和声波里的字一样大）。 */
  startSize: number;
}

export function launch(char: string, from: { x: number; y: number }, to: Landing, opts: FlightOptions) {
  const el = document.createElement("span");
  el.textContent = randomGlyph();
  const ink = opts.dark ? "245,245,247" : "29,29,31";
  Object.assign(el.style, {
    position: "absolute",
    left: "0",
    top: "0",
    fontFamily: to.fontFamily,
    fontSize: `${to.size}px`,
    lineHeight: `${to.lineHeight}px`,
    whiteSpace: "pre",
    color: `rgb(${ink})`,
    textShadow: opts.dark ? `0 0 8px rgba(${ink},0.85)` : `0 0 6px rgba(${ink},0.3)`,
    transformOrigin: "0 0",
    willChange: "transform, opacity",
    opacity: "0",
  });
  ensureLayer().appendChild(el);
  // 字的左上角对准落点；起点是波峰（字的中心），控制点抬在两者上方。
  const fromTopLeft = { x: from.x - opts.startSize / 2, y: from.y - opts.startSize / 2 };
  flyers.add({
    el,
    char,
    from: fromTopLeft,
    ctrl: { x: fromTopLeft.x + (to.x - fromTopLeft.x) * 0.35, y: Math.min(fromTopLeft.y, to.y) - 36 },
    to: { x: to.x, y: to.y },
    scale0: Math.min(1, opts.startSize / to.size),
    start: performance.now() + opts.delay,
    duration: opts.duration,
    swapped: 0,
    settled: false,
  });
  if (!raf) raf = window.requestAnimationFrame(tick);
}

/** 不要了（取消 / 输入框没了）：飞着的全收掉。 */
export function clearFlights() {
  for (const f of flyers) f.el.remove();
  flyers.clear();
  if (raf) window.cancelAnimationFrame(raf);
  raf = 0;
}
