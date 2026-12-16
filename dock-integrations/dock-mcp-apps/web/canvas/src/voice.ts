// 朗读字幕：浏览器自带的语音合成（speechSynthesis），不联网、不另装。一步一步读，读完通知播放器（画面等声音）。

const CJK = /[㐀-鿿豈-﫿]/;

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
  /** 正在读第几步（读完了为 null）。 */
  speaking: number | null = null;

  /** 读这几句；读完（或出错）调 `done`。再调一次会先停掉上一次。 */
  speak(step: number, lines: readonly string[], rate: number, done: () => void) {
    this.cancel();
    if (!voiceSupported() || !lines.length) {
      done();
      return;
    }
    const my = ++this.token;
    this.speaking = step;
    const synth = window.speechSynthesis;
    let i = 0;
    const next = () => {
      if (my !== this.token) return;
      if (i >= lines.length) {
        this.speaking = null;
        done();
        return;
      }
      const u = new SpeechSynthesisUtterance(lines[i++]);
      const v = pickVoice(u.text);
      if (v) {
        u.voice = v;
        u.lang = v.lang;
      } else u.lang = CJK.test(u.text) ? "zh-CN" : "en-US";
      u.rate = Math.max(0.5, Math.min(2, rate));
      u.onend = next;
      u.onerror = next;
      synth.speak(u);
    };
    next();
  }

  cancel() {
    this.token++;
    this.speaking = null;
    if (voiceSupported()) window.speechSynthesis.cancel();
  }
}
