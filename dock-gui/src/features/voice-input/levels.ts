// 听写助手每 1/30 秒一帧频段音量，但一批批到（一次音频回调几帧）。这里排成队按帧长放出来，
// 画面才是匀速的；落后太多就跳到最近几帧，断了流（停下 / 收尾）就慢慢回到 0。

export class LevelFeed {
  private queue: number[][] = [];
  private hop = 1 / 30;
  private elapsed = 0;

  reset() {
    this.queue = [];
    this.elapsed = 0;
  }

  push(frames: number[][], hop: number) {
    if (hop > 0) this.hop = hop;
    this.queue.push(...frames);
    // 落后超过 8 帧（约 0.25 秒）：只留最近 3 帧，别越拖越久。
    if (this.queue.length > 8) this.queue.splice(0, this.queue.length - 3);
  }

  /** 往前走 `dt` 秒，回现在这一帧；没有帧可放时回 null（画面自己回落）。 */
  advance(dt: number): number[] | null {
    this.elapsed += dt;
    while (this.elapsed >= this.hop && this.queue.length > 1) {
      this.queue.shift();
      this.elapsed -= this.hop;
    }
    // 最后一帧放完了又过了几帧时间还没新的：流断了。
    if (this.queue.length <= 1 && this.elapsed > this.hop * 3) {
      this.queue = [];
      this.elapsed = 0;
    }
    return this.queue[0] ?? null;
  }
}
