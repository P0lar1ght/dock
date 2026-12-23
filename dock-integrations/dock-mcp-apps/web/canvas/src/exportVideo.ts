// 把一场演出导出成 MP4：逐帧画（和播放时同一个 Show），用 WebCodecs（mediabunny）在本机编码。不上传、不经服务器。
// 声音混成一条：配音 + 音效 + 压在下面的配乐。
// 做法参考 Drawcast 的 src/player/export.ts（MIT，Copyright (c) 2026 Jude Gao）。

import {
  AudioBufferSource,
  BufferTarget,
  CanvasSource,
  getFirstEncodableAudioCodec,
  getFirstEncodableVideoCodec,
  Mp4OutputFormat,
  Output,
  Quality,
} from "mediabunny";
import { level } from "./loudness.ts";
import { playMusic, playSound, type MusicMood } from "./sound.ts";
import type { SoundCue, TraceStep, Viewport } from "./timeline.ts";

export const FPS = 30;
/** 字幕条占的高度比例：镜头把画面摆在它上面。 */
export const videoView = (width: number, height: number): Viewport => ({ width, height, pad: { top: height * 0.03, right: width * 0.02, bottom: height * 0.11, left: width * 0.02 } });

const AUDIO_RATE = 48_000;

export interface Track {
  /** 配音：每段 WAV 和它开始的时刻（秒）、多长；`rate` 播快一点就尖、慢一点就沉（角色的嗓门）。 */
  voice: readonly { t: number; d: number; bytes: ArrayBuffer; rate?: number }[];
  sounds: readonly SoundCue[];
  music: MusicMood;
}

/** 混音：人声居中、音效轻一点、配乐让着人声，最后拉到统一的响度。采样率由浏览器换算。 */
export async function mixdown(track: Track, seconds: number): Promise<AudioBuffer> {
  const ctx = new OfflineAudioContext(2, Math.ceil(seconds * AUDIO_RATE), AUDIO_RATE);
  const master = ctx.createDynamicsCompressor();
  master.threshold.value = -9;
  master.ratio.value = 4;
  master.attack.value = 0.004;
  master.release.value = 0.18;
  master.connect(ctx.destination);
  const fx = ctx.createGain();
  fx.gain.value = track.voice.length ? 0.62 : 0.9;
  fx.connect(master);
  for (const s of track.sounds) if (s.t >= 0 && s.t < seconds) playSound(ctx, fx, s, s.t);
  playMusic(ctx, master, track.music, 0, seconds, track.voice);
  for (const l of track.voice) {
    const src = ctx.createBufferSource();
    src.buffer = await ctx.decodeAudioData(l.bytes.slice(0));
    src.playbackRate.value = l.rate ?? 1;
    src.connect(master);
    src.start(l.t);
  }
  const mix = await ctx.startRendering();
  level(Array.from({ length: mix.numberOfChannels }, (_, c) => mix.getChannelData(c)));
  return mix;
}

export interface RenderOptions {
  width: number;
  height: number;
  seconds: number;
  /** 画第 t 秒。画布已经是 width × height。 */
  draw: (ctx: CanvasRenderingContext2D, t: number) => void;
  audio?: AudioBuffer | null;
  onProgress?: (p: number) => void;
  signal?: AbortSignal;
}

export interface ExportResult {
  blob: Blob;
  /** 有声音，但这个环境编不了音频：导出的是无声的。 */
  muted: boolean;
}

/**
 * 编码器写的都是有限范围（纯白 = 235），WebKit 却报「全范围」，写进文件后播放器照着放，白就成了灰
 * （2026-12-23 在桌面端导出的片子上量到的；码流自己没带标记，以容器里这一份为准）。
 */
export function limitedRange(meta: EncodedVideoChunkMetadata | undefined): void {
  const config = meta?.decoderConfig;
  if (!config?.colorSpace) return;
  const { primaries, transfer, matrix } = config.colorSpace;
  meta!.decoderConfig = { ...config, colorSpace: { primaries, transfer, matrix, fullRange: false } };
}

/** 逐帧渲染并编码成 MP4。环境不支持 WebCodecs 编码时抛错（中文说明）。 */
export async function renderVideo(o: RenderOptions): Promise<ExportResult> {
  const codec = await getFirstEncodableVideoCodec(["avc", "vp9", "av1"], { width: o.width, height: o.height });
  if (!codec) throw new Error("这个环境不支持视频编码（WebCodecs），换个浏览器 / 宿主再试");
  const canvas = document.createElement("canvas");
  canvas.width = o.width;
  canvas.height = o.height;
  const ctx = canvas.getContext("2d")!;
  const target = new BufferTarget();
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target });
  const source = new CanvasSource(canvas, { codec, quality: new Quality("high"), onEncodedPacket: (_, meta) => limitedRange(meta) });
  output.addVideoTrack(source, { frameRate: FPS });
  const audioCodec = o.audio
    ? await getFirstEncodableAudioCodec(["aac", "opus"], { numberOfChannels: o.audio.numberOfChannels, sampleRate: AUDIO_RATE, quality: new Quality("high") })
    : null;
  const sound = audioCodec ? new AudioBufferSource({ codec: audioCodec, quality: new Quality("high") }) : null;
  if (sound) output.addAudioTrack(sound);
  await output.start();
  const n = Math.max(1, Math.ceil(o.seconds * FPS));
  try {
    if (sound && o.audio) {
      await sound.add(o.audio);
      sound.close();
    }
    for (let i = 0; i < n; i++) {
      if (o.signal?.aborted) throw new DOMException("已取消", "AbortError");
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.globalAlpha = 1;
      o.draw(ctx, i / FPS);
      await source.add(i / FPS, 1 / FPS);
      o.onProgress?.((i + 1) / n);
    }
    await output.finalize();
  } catch (e) {
    await output.cancel().catch(() => {});
    throw e;
  }
  return { blob: new Blob([target.buffer!], { type: "video/mp4" }), muted: !!o.audio && !sound };
}

/** 导出的文件名：剧本里第一个大标题 > 第一场的名字 > 页名（和 film.rs `title_of` / `safe_name` 一套）。 */
export function filmName(run: readonly TraceStep[], page: string): string {
  const big = run.flatMap((r) => r.beats ?? []).filter((b) => b.op === "title").flatMap((b) => (b.setPending ?? []) as { text?: unknown }[]).find((e) => typeof e.text === "string")?.text as string | undefined;
  const raw = big ?? run.find((r) => r.scene?.title)?.scene?.title ?? page;
  const name = [...raw.replace(/[\p{Cc}/\\:*?"<>|]/gu, " ").replace(/\s+/g, " ").trim().replace(/^\.+|\.+$/g, "")].slice(0, 60).join("");
  return `${name || "讲解"}.mp4`;
}

/** 声音的起伏（每 1/60 秒一格，0–1）：嘴跟着它张合。 */
export function envelope(b: AudioBuffer): Float32Array {
  const d = b.getChannelData(0);
  const hop = Math.floor(b.sampleRate / 60);
  const out = new Float32Array(Math.ceil(d.length / hop));
  let max = 0.02;
  for (let i = 0; i < out.length; i++) {
    let sum = 0;
    const end = Math.min(d.length, (i + 1) * hop);
    for (let k = i * hop; k < end; k++) sum += d[k] * d[k];
    out[i] = Math.sqrt(sum / hop);
    max = Math.max(max, out[i]);
  }
  for (let i = 0; i < out.length; i++) {
    const v = Math.max(0, out[i] / max - 0.06) * 1.35;
    // 快开慢合，嘴不发抖。
    out[i] = Math.min(1, i ? Math.max(v, out[i - 1] * 0.8) : v);
  }
  return out;
}

export async function blobToBase64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}
