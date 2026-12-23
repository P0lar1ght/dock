// 朗读字幕。有合成好的配音（narration.ts）就放配音，没有就用浏览器自带的语音合成（speechSynthesis）。
// 一步一步读，读完通知播放器（画面等声音）。

import { clipUrl, type Clip } from "./narration";
import { SENTENCE_GAP } from "./timeline";

const CJK = /[㐀-鿿豈-﫿]/;
/** 一小段静音：在用户点击的那一刻放一下，之后脚本才放得出声音（WebKit 按元素算手势）。 */
const SILENCE = `data:audio/wav;base64,UklGRuQDAABXQVZFZm10IBAAAAABAAEAwF0AAIC7AAACABAAZGF0YcADAAAA${"A".repeat(1279)}=`;

export const voiceSupported = (): boolean => typeof window !== "undefined" && "speechSynthesis" in window && typeof SpeechSynthesisUtterance !== "undefined";

function pickVoice(text: string): SpeechSynthesisVoice | null {
  const voices = window.speechSynthesis.getVoices();
  if (!voices.length) return null;
  const want = CJK.test(text) ? /^zh/i : /^en/i;
  const local = voices.filter((v) => want.test(v.lang));
  return local.find((v) => v.localService && /premium|enhanced|natural/i.test(v.name)) ?? local.find((v) => v.localService) ?? local[0] ?? null;
}

export class Voice {
  private token = 0;
  private audio: HTMLAudioElement | null = null;
  private gap = 0;
  private rate = 1;
  /** 角色的嗓门：播快一点就尖、慢一点就沉。 */
  private pitch = 1;
  /** 正在读第几步（读完了为 null）。 */
  speaking: number | null = null;

  private readonly clipOf: (text: string) => Clip | undefined;

  constructor(clipOf: (text: string) => Clip | undefined = () => undefined) {
    this.clipOf = clipOf;
  }

  private player(): HTMLAudioElement {
    if (!this.audio) {
      this.audio = new Audio();
      this.audio.preservesPitch = true;
    }
    return this.audio;
  }

  /** 要在点击事件里同步调用。 */
  unlock() {
    const a = this.player();
    a.src = SILENCE;
    void a.play().catch(() => {});
  }

  /** 倍速：配音当场变，系统语音从下一句起变。 */
  setRate(rate: number) {
    this.rate = rate;
    if (this.audio) this.audio.playbackRate = rate * this.pitch;
  }

  /**
   * 读这几句；读完（或出错）调 `done`。再调一次会先停掉上一次。
   * `skip`：第一句从第几秒开始（拖进度条拖到了句子中间；只对配音有效）。
   */
  speak(step: number, lines: readonly string[], rate: number, done: () => void, skip = 0, pitch = 1) {
    this.cancel();
    this.rate = rate;
    this.pitch = pitch;
    if (!lines.length) {
      done();
      return;
    }
    const my = ++this.token;
    this.speaking = step;
    let i = 0;
    const next = () => {
      if (my !== this.token) return;
      if (i >= lines.length) {
        this.speaking = null;
        done();
        return;
      }
      const text = lines[i++];
      const from = i === 1 ? skip : 0;
      const clip = this.clipOf(text);
      if (clip) this.playClip(clip, from, my, next);
      else if (voiceSupported()) this.utter(text, next);
      else next();
    };
    next();
  }

  private playClip(clip: Clip, from: number, my: number, next: () => void) {
    if (from >= clip.seconds / this.pitch) {
      next();
      return;
    }
    const a = this.player();
    let ended = false;
    const end = () => {
      if (ended || my !== this.token) return;
      ended = true;
      // 句间停顿和时间轴上的一样长，声音和字幕才对得上。
      this.gap = window.setTimeout(next, (SENTENCE_GAP * 1000) / this.rate);
    };
    a.onended = end;
    a.onerror = end;
    a.src = clipUrl(clip);
    a.preservesPitch = this.pitch === 1;
    a.playbackRate = this.rate * this.pitch;
    if (from > 0) a.currentTime = from * this.pitch;
    a.play().catch(end);
  }

  private utter(text: string, next: () => void) {
    const u = new SpeechSynthesisUtterance(text);
    const v = pickVoice(u.text);
    if (v) {
      u.voice = v;
      u.lang = v.lang;
    } else u.lang = CJK.test(u.text) ? "zh-CN" : "en-US";
    u.pitch = Math.max(0.4, Math.min(1.8, 1 + (this.pitch - 1) * 2.4));
    u.rate = Math.max(0.5, Math.min(2, this.rate));
    u.onend = next;
    u.onerror = next;
    window.speechSynthesis.speak(u);
  }

  cancel() {
    this.token++;
    this.speaking = null;
    window.clearTimeout(this.gap);
    if (this.audio) {
      this.audio.onended = null;
      this.audio.onerror = null;
      this.audio.pause();
    }
    if (voiceSupported()) window.speechSynthesis.cancel();
  }
}
