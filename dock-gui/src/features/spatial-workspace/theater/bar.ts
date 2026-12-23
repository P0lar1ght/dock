// 动画的进度条：横着是真实的时间（想了多久、跑了多久一眼看得出），每段按它在干什么上色。

import { INK, mix } from "dock-core/sketch";
import { excalidrawDark } from "../theme";
import type { Reel, Shot } from "./reel";

const TONE: Partial<Record<Shot["kind"], string>> = { think: "#d0bfff", idle: "#d0bfff", look: "#a5d8ff", web: "#a5d8ff", edit: "#b2f2bb", run: "#96f2d7", tell: "#ffec99", say: "#ffec99" };
/** 一眨眼就做完的也看得见。 */
const MIN_W = 2;
const H = 10;

export function drawBar(ctx: CanvasRenderingContext2D, reel: Reel, t: number, w: number, h: number, dark: boolean): void {
  const color = (hex: string) => (dark ? excalidrawDark(hex) : hex);
  const now = reel.realAt(t);
  const total = Math.max(1, reel.real);
  const y = h / 2;
  ctx.clearRect(0, 0, w, h);
  ctx.save();
  ctx.beginPath();
  ctx.roundRect(0, y - H / 2, w, H, H / 2);
  ctx.clip();
  ctx.fillStyle = color("#eceff2");
  ctx.fillRect(0, 0, w, h);
  for (const s of reel.shots) {
    const r1 = s.open ? reel.real : s.r1;
    if (r1 <= s.r0 && !s.act) continue;
    // 深色底上按 Excalidraw 换出来的浅色太暗，分不出段：用原来的颜色，压淡一点。
    ctx.globalAlpha = (s.r0 <= now ? 1 : 0.38) * (dark ? 0.72 : 1);
    ctx.fillStyle = !s.ok ? "#ffa8a8" : (TONE[s.act?.cls ?? s.kind] ?? "#ffd8a8");
    ctx.fillRect((s.r0 / total) * w, y - H / 2, Math.max(MIN_W, ((r1 - s.r0) / total) * w - 1), H);
  }
  ctx.restore();
  const x = mix(7, w - 7, Math.min(1, now / total));
  ctx.fillStyle = color("#ffffff");
  ctx.strokeStyle = color(INK);
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.arc(x, y, 6, 0, 7);
  ctx.fill();
  ctx.stroke();
}

/** `m:ss`。 */
export function clockText(ms: number): string {
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}
