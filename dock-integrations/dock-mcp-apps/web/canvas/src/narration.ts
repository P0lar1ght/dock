// 旁白的音频：一句一句向服务器要（canvas_speech），按播放顺序排队，先到先用。
// 语音服务通常一次只能合成一句，所以这里也一句一句发；跳到别处时先要那里的。

export interface Clip {
  /** 这句真正念多久（秒）。时间轴按它排。 */
  seconds: number;
  /** WAV 的 base64。 */
  base64: string;
}

export const clipUrl = (c: Clip) => `data:audio/wav;base64,${c.base64}`;

export function clipBytes(c: Clip): ArrayBuffer {
  const bin = atob(c.base64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out.buffer;
}

export class Narration {
  private clips = new Map<string, Clip>();
  private queue: string[] = [];
  private busy = false;
  private waiters: (() => void)[] = [];
  /** 换一次配置加一：之前发出去的请求回来就作废。 */
  private epoch = 0;
  /** 合成不了的原因。出过错就整段不再要（换系统语音），直到 `retry`：半路换人念更难听。 */
  error: string | null = null;

  private readonly fetchClip: (text: string) => Promise<Clip>;
  private readonly onChange: () => void;

  constructor(fetchClip: (text: string) => Promise<Clip>, onChange: () => void) {
    this.fetchClip = fetchClip;
    this.onChange = onChange;
  }

  /** 出过错就都不给：前几句配音、后几句系统语音，更难听。 */
  get(text: string): Clip | undefined {
    return this.error === null ? this.clips.get(text) : undefined;
  }

  /** 有结果了：合成好了，或者确定合成不了。 */
  settled(text: string): boolean {
    return this.error !== null || this.clips.has(text);
  }

  /** 换了音色 / 地址：旧的声音不能接着用。 */
  reset() {
    this.epoch++;
    this.queue = [];
    this.clips.clear();
    this.retry();
  }

  retry() {
    this.error = null;
  }

  /** 接下来要这些，按这个顺序（盖掉之前排的）。 */
  want(texts: readonly string[]) {
    this.queue = [...new Set(texts)].filter((t) => !this.settled(t));
    void this.pump();
  }

  /** 全都要，等齐（或者出错）再回。`onProgress` 收已经好了几句。 */
  async all(texts: readonly string[], onProgress: (done: number) => void): Promise<void> {
    const list = [...new Set(texts)];
    this.want(list);
    for (;;) {
      onProgress(list.filter((t) => this.clips.has(t)).length);
      if (list.every((t) => this.settled(t))) return;
      // 中途被别处的 want 改了队列：把还缺的补回去。
      if (!this.busy) this.want(list);
      await new Promise<void>((r) => this.waiters.push(r));
    }
  }

  private async pump() {
    if (this.busy) return;
    this.busy = true;
    try {
      while (this.queue.length) {
        const text = this.queue.shift()!;
        if (this.settled(text)) continue;
        const epoch = this.epoch;
        let clip: Clip | null = null;
        let why: unknown;
        // 偶发的失败再试一次；还不行就当服务不可用。
        for (let i = 0; i < 2 && !clip && epoch === this.epoch; i++) {
          try {
            clip = await this.fetchClip(text);
          } catch (e) {
            why = e;
          }
        }
        // 等的时候换了配置：这个结果（好的坏的）都不算，还要的话 want 已经重新排上了。
        if (epoch !== this.epoch) continue;
        if (clip) this.clips.set(text, clip);
        else {
          this.error = String((why as Error)?.message ?? why);
          this.queue = [];
        }
        this.changed();
      }
    } finally {
      this.busy = false;
      this.wake();
    }
  }

  private changed() {
    this.onChange();
    this.wake();
  }

  private wake() {
    for (const w of this.waiters.splice(0)) w();
  }
}
