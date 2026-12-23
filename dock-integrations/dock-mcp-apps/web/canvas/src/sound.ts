// 音效和配乐：全部现场合成（没有素材文件），播放时走 AudioContext，导出时走 OfflineAudioContext，两边一样。
//
// 音效跟着时间轴的 sounds：铅笔沙沙、落地咚、纸页哗啦、小人脚步……都很轻，压在人声下面。

import { hash, rnd } from "dock-core/sketch";
import type { SoundCue } from "./timeline.ts";

type Ctx = BaseAudioContext;

const noiseCache = new WeakMap<Ctx, AudioBuffer>();
function noiseBuffer(ctx: Ctx): AudioBuffer {
  let b = noiseCache.get(ctx);
  if (!b) {
    b = ctx.createBuffer(1, ctx.sampleRate * 2, ctx.sampleRate);
    const d = b.getChannelData(0);
    let x = 1234567;
    for (let i = 0; i < d.length; i++) {
      x = (Math.imul(x, 1103515245) + 12345) & 0x7fffffff;
      d[i] = (x / 0x3fffffff) - 1;
    }
    noiseCache.set(ctx, b);
  }
  return b;
}

function noise(ctx: Ctx, out: AudioNode, t: number, d: number, filter: { type: BiquadFilterType; f: number; to?: number; q?: number }, vol: number, attack = 0.005): GainNode {
  const src = ctx.createBufferSource();
  src.buffer = noiseBuffer(ctx);
  src.loop = true;
  const f = ctx.createBiquadFilter();
  f.type = filter.type;
  f.frequency.setValueAtTime(filter.f, t);
  if (filter.to) f.frequency.exponentialRampToValueAtTime(filter.to, t + d);
  f.Q.value = filter.q ?? 0.8;
  const g = ctx.createGain();
  g.gain.setValueAtTime(0.0001, t);
  g.gain.linearRampToValueAtTime(vol, t + attack);
  g.gain.exponentialRampToValueAtTime(0.0001, t + d);
  src.connect(f).connect(g).connect(out);
  src.start(t, rnd(t * 7.7) * 1.5);
  src.stop(t + d + 0.02);
  return g;
}

function tone(ctx: Ctx, out: AudioNode, t: number, d: number, f: number, to: number, vol: number, type: OscillatorType = "sine", attack = 0.004): void {
  const o = ctx.createOscillator();
  o.type = type;
  o.frequency.setValueAtTime(f, t);
  if (to !== f) o.frequency.exponentialRampToValueAtTime(to, t + d);
  const g = ctx.createGain();
  g.gain.setValueAtTime(0.0001, t);
  g.gain.linearRampToValueAtTime(vol, t + attack);
  g.gain.exponentialRampToValueAtTime(0.0001, t + d);
  o.connect(g).connect(out);
  o.start(t);
  o.stop(t + d + 0.02);
}

/** 响一下。`t` 是这个 AudioContext 的时刻。 */
export function playSound(ctx: Ctx, out: AudioNode, s: SoundCue, t: number): void {
  const seed = hash(`${s.kind}${s.t.toFixed(2)}`);
  const j = 0.94 + rnd(seed) * 0.12;
  switch (s.kind) {
    case "pencil": {
      // 一笔一笔：长短不一的沙沙声，画多久响多久。
      let at = 0;
      for (let i = 0; at < s.d - 0.03 && i < 60; i++) {
        const d = 0.07 + rnd(seed + i * 3.1) * 0.13;
        noise(ctx, out, t + at, d, { type: "bandpass", f: 2600 + rnd(seed + i) * 2400, to: 3400 + rnd(seed + i * 1.7) * 2400, q: 0.9 }, 0.032 + rnd(seed + i * 2.3) * 0.028, d * 0.3);
        at += d + 0.015 + rnd(seed + i * 5.3) * 0.05;
      }
      break;
    }
    case "erase":
      for (let i = 0; i < 4; i++) noise(ctx, out, t + i * 0.11, 0.11, { type: "bandpass", f: i % 2 ? 900 : 1300, to: i % 2 ? 1400 : 800, q: 0.7 }, 0.075, 0.03);
      break;
    case "steps": {
      const gap = 0.2;
      for (let at = 0; at < s.d; at += gap) {
        noise(ctx, out, t + at, 0.05, { type: "lowpass", f: 620 + rnd(seed + at * 9) * 300 }, 0.13);
        tone(ctx, out, t + at, 0.05, 150 * j, 90, 0.05);
      }
      break;
    }
    case "pop":
      tone(ctx, out, t, 0.09, 420 * j, 980 * j, 0.17);
      break;
    case "thud":
      tone(ctx, out, t, 0.2, 170, 58, 0.3);
      noise(ctx, out, t, 0.07, { type: "lowpass", f: 900 }, 0.16);
      break;
    case "rise":
      tone(ctx, out, t, Math.max(0.2, s.d * 0.7), 260, 720, 0.09, "triangle", 0.05);
      break;
    case "whoosh":
      noise(ctx, out, t, Math.max(0.3, Math.min(0.9, s.d)), { type: "bandpass", f: 500, to: 1700, q: 1.1 }, 0.12, Math.min(0.3, s.d * 0.45));
      break;
    case "page":
      noise(ctx, out, t, 0.55, { type: "highpass", f: 1500, to: 4200 }, 0.085, 0.2);
      noise(ctx, out, t + 0.38, 0.16, { type: "bandpass", f: 700, q: 0.7 }, 0.12, 0.01);
      break;
    case "boing":
      tone(ctx, out, t, 0.13, 240 * j, 520 * j, 0.13, "triangle");
      tone(ctx, out, t + 0.12, 0.2, 520 * j, 300 * j, 0.09, "triangle");
      break;
    case "chime":
      [1318.5, 1760, 2217.5].forEach((f, i) => tone(ctx, out, t + i * 0.07, 0.7, f, f, 0.055));
      break;
    case "tada":
      [523.25, 659.25, 783.99, 1046.5].forEach((f, i) => {
        tone(ctx, out, t + i * 0.075, i === 3 ? 0.9 : 0.35, f, f, 0.1, "triangle");
        tone(ctx, out, t + i * 0.075, i === 3 ? 0.9 : 0.35, f * 2, f * 2, 0.03);
      });
      noise(ctx, out, t + 0.22, 0.6, { type: "highpass", f: 5200 }, 0.035);
      break;
    case "coin":
      tone(ctx, out, t, 0.08, 987.8, 987.8, 0.07, "square");
      tone(ctx, out, t + 0.08, 0.4, 1318.5, 1318.5, 0.07, "square");
      break;
    case "poof":
      noise(ctx, out, t, 0.34, { type: "lowpass", f: 1800, to: 320 }, 0.2, 0.012);
      break;
    case "boom":
      tone(ctx, out, t, 0.7, 96, 32, 0.5);
      noise(ctx, out, t, 0.7, { type: "lowpass", f: 1400, to: 120 }, 0.4, 0.006);
      break;
    case "hit":
      noise(ctx, out, t, 0.13, { type: "bandpass", f: 1100, to: 380, q: 0.6 }, 0.28);
      tone(ctx, out, t, 0.12, 220, 90, 0.2);
      break;
    case "zap":
      for (let i = 0; i < 5; i++) tone(ctx, out, t + i * 0.045, 0.05, 1800 - i * 190, 500, 0.05, "sawtooth");
      break;
    case "rattle":
      for (let i = 0; i < 6; i++) noise(ctx, out, t + i * 0.075, 0.05, { type: "bandpass", f: 1500 + (i % 2) * 500, q: 2 }, 0.08);
      break;
    case "send":
      tone(ctx, out, t, 0.18, 660 * j, 1100 * j, 0.07);
      break;
  }
}

// ---- 配乐 ----

export type MusicMood = "bright" | "calm" | "curious" | "none";
export const MUSIC: MusicMood[] = ["bright", "calm", "curious", "none"];
const A4 = 440;
const hz = (midi: number) => A4 * 2 ** ((midi - 69) / 12);
const SONGS: Record<Exclude<MusicMood, "none">, { bpm: number; chords: number[][]; bass: number[]; hits: string; shaker: number }> = {
  bright: { bpm: 104, chords: [[60, 64, 67, 71], [59, 62, 67, 71], [57, 60, 64, 67], [57, 60, 65, 69]], bass: [36, 43, 45, 41], hits: "x.xx.xx.x.xx.x.x", shaker: 0.016 },
  calm: { bpm: 78, chords: [[60, 64, 67, 74], [57, 60, 64, 71], [53, 57, 60, 67], [55, 59, 62, 69]], bass: [36, 45, 41, 43], hits: "x...x.x...x.x...", shaker: 0 },
  curious: { bpm: 96, chords: [[57, 60, 64, 71], [55, 59, 62, 69], [53, 57, 60, 67], [52, 56, 59, 62]], bass: [45, 43, 41, 40], hits: "x..x..x.x..x.x..", shaker: 0.01 },
};

/** 铺一段配乐：木琴一样的拨弦、低音、垫音。`speech` 里的时段压低，让出人声。 */
export function playMusic(ctx: Ctx, out: AudioNode, mood: MusicMood, t0: number, seconds: number, speech: readonly { t: number; d: number }[], volume = 1): void {
  if (mood === "none" || !SONGS[mood]) return;
  const song = SONGS[mood];
  const bus = ctx.createGain();
  const full = 0.42 * volume;
  const low = 0.17 * volume;
  bus.gain.setValueAtTime(0.0001, t0);
  bus.gain.linearRampToValueAtTime(full, t0 + 0.9);
  // 相邻两句挨得近就一直压着，不一起一伏地喘。
  const spans: { a: number; b: number }[] = [];
  for (const s of [...speech].sort((a, b) => a.t - b.t)) {
    const last = spans[spans.length - 1];
    if (last && s.t - last.b < 1.6) last.b = Math.max(last.b, s.t + s.d);
    else spans.push({ a: s.t, b: s.t + s.d });
  }
  for (const { a, b } of spans) {
    bus.gain.setTargetAtTime(low, t0 + Math.max(0.9, a - 0.25), 0.14);
    bus.gain.setTargetAtTime(full, t0 + b + 0.15, 0.45);
  }
  bus.gain.setTargetAtTime(0.0001, t0 + Math.max(0, seconds - 1.6), 0.5);
  const warm = ctx.createBiquadFilter();
  warm.type = "lowpass";
  warm.frequency.value = 5200;
  bus.connect(warm).connect(out);
  const beat = 60 / song.bpm;
  const step = beat / 2;
  const bar = step * 8;
  const pluck = (t: number, midi: number, vol: number) => {
    tone(ctx, bus, t, 0.55, hz(midi), hz(midi), vol, "triangle");
    tone(ctx, bus, t, 0.16, hz(midi + 12), hz(midi + 12), vol * 0.45);
  };
  for (let b = 0; b * bar < seconds; b++) {
    const c = b % 4;
    const at = t0 + b * bar;
    const chord = song.chords[c];
    // 开头两小节只有垫音和零星拨弦，再慢慢满起来。
    const busy = b < 2 ? 0.45 : 1;
    for (const n of chord.slice(0, 3)) tone(ctx, bus, at, bar * 1.02, hz(n), hz(n), 0.035, "triangle", bar * 0.3);
    if (b > 0) {
      tone(ctx, bus, at, beat * 1.6, hz(song.bass[c]), hz(song.bass[c]), 0.2);
      tone(ctx, bus, at + beat * 2.5, beat * 0.9, hz(song.bass[c] + (b % 2 ? 7 : 0)), hz(song.bass[c] + (b % 2 ? 7 : 0)), 0.14);
    }
    for (let i = 0; i < 8; i++) {
      const r = rnd(b * 8 + i + song.bpm);
      if (song.hits[(i + (b % 2) * 8) % 16] === "x" && r < busy + 0.1) {
        const up = rnd(b * 3.3 + i * 7.1) > 0.62 ? 12 : 0;
        pluck(at + i * step, chord[Math.floor(rnd(b * 5.7 + i * 3.7) * chord.length)] + 12 + up, 0.085 + (i % 4 === 0 ? 0.035 : 0));
      }
      if (song.shaker && b > 1) noise(ctx, bus, at + i * step, 0.045, { type: "highpass", f: 7200 }, song.shaker * (i % 2 ? 1 : 0.55));
    }
  }
}
