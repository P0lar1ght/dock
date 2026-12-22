// 播放时的声音：铅笔沙沙、脚步、翻页……跟着时间轴响，配乐垫在下面。和导出的视频用同一套合成（sound.ts）。
// 只在用户打开声音之后才响；倍速时音效照样对得上，配乐不变速。

import { playMusic, playSound, type MusicMood } from "./sound.ts";
import type { Timeline } from "./timeline.ts";

const AHEAD = 0.25;

export class Soundtrack {
  private ctx: AudioContext | null = null;
  private fx: GainNode | null = null;
  private bed: GainNode | null = null;
  private next = 0;
  private on = false;

  /** 要在点击里同步调用：浏览器按手势放行声音。 */
  unlock(): void {
    try {
      this.ctx ??= new AudioContext();
      void this.ctx.resume();
    } catch {
      this.ctx = null;
    }
  }

  /** 从 `t` 起接着响。 */
  start(tl: Timeline, t: number, rate: number, music: MusicMood = "bright"): void {
    this.stop();
    const c = this.ctx;
    if (!c) return;
    this.on = true;
    this.fx = c.createGain();
    this.fx.gain.value = 0.55;
    this.fx.connect(c.destination);
    this.bed = c.createGain();
    this.bed.gain.value = 0.8;
    this.bed.connect(c.destination);
    this.next = t;
    const left = (tl.duration - t) / rate;
    const lines = tl.steps.flatMap((s) => s.sentences).filter((s) => s.t1 > t).map((s) => ({ t: Math.max(0, (s.t0 - t) / rate), d: (s.t1 - Math.max(t, s.t0)) / rate }));
    if (left > 3) playMusic(c, this.bed, music, c.currentTime + 0.05, left, lines, 0.8);
  }

  /** 画面走到 `t` 了：把接下来一小会儿的音效排上。 */
  tick(tl: Timeline, t: number, rate: number): void {
    if (!this.on || !this.ctx || !this.fx) return;
    const to = t + AHEAD * rate;
    for (const s of tl.sounds) {
      if (s.t < this.next) continue;
      if (s.t >= to) break;
      playSound(this.ctx, this.fx, { ...s, d: s.d / rate }, this.ctx.currentTime + Math.max(0, (s.t - t) / rate));
    }
    this.next = Math.max(this.next, to);
  }

  stop(): void {
    this.on = false;
    const c = this.ctx;
    for (const g of [this.fx, this.bed]) {
      if (!g || !c) continue;
      g.gain.cancelScheduledValues(c.currentTime);
      g.gain.setTargetAtTime(0, c.currentTime, 0.05);
      window.setTimeout(() => g.disconnect(), 400);
    }
    this.fx = this.bed = null;
  }
}
