// 把一次施工导出成 MP4：按时间轴逐帧画（Excalidraw 的 exportToCanvas，镜头区域当作 exportingFrame 裁出来），
// 叠上导演提示和字幕，用 WebCodecs（mediabunny）在本机编码。不上传、不经服务器。
// 做法参考 Drawcast 的 src/player/export.ts（MIT，Copyright (c) 2026 Jude Gao）。

import { exportToCanvas } from "@excalidraw/excalidraw";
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
import { minJerk, pointAt, type Pt } from "./motion.ts";
import { cameraAt, resolveCamera, type ActiveCue, type Cam, type Timeline, type Viewport } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */

export const VIDEO_W = 1280;
export const VIDEO_H = 720;
const FPS = 30;
/** 字幕条占的高度：镜头把画面摆在它上面。 */
const CAPTION_BAND = 96;

export const VIDEO_VIEW: Viewport = { width: VIDEO_W, height: VIDEO_H, pad: { top: 36, right: 48, bottom: CAPTION_BAND + 12, left: 48 } };

function cameraFrame(cam: Cam): Record<string, any> {
  const w = VIDEO_W / cam.zoom;
  const h = VIDEO_H / cam.zoom;
  return {
    type: "frame", id: "dock-export-camera", name: null, x: cam.cx - w / 2, y: cam.cy - h / 2, width: w, height: h,
    angle: 0, strokeColor: "transparent", backgroundColor: "transparent", fillStyle: "solid", strokeWidth: 1,
    strokeStyle: "solid", roughness: 0, opacity: 100, groupIds: [], frameId: null, roundness: null, seed: 1,
    version: 1, versionNonce: 1, isDeleted: false, boundElements: null, updated: 1, link: null, locked: false,
    index: "a0",
  };
}

/** 导演提示（point 的光圈、send 的光点）画在一帧上。pulse 已经在元素上。 */
export function drawCues(ctx: CanvasRenderingContext2D, cues: readonly ActiveCue[], toScreen: (p: Pt) => Pt, scale: number) {
  for (const a of cues) {
    if (a.cue.kind === "point" && a.target) {
      const s = toScreen(a.target);
      const wave = (a.p * 1.6) % 1;
      const alpha = 1 - Math.pow(a.p, 2.2) * 0.7;
      ctx.save();
      ctx.globalAlpha = alpha;
      ctx.strokeStyle = "#e03131";
      ctx.lineWidth = 2 * scale;
      ctx.globalAlpha = alpha * (1 - wave);
      ctx.beginPath();
      ctx.arc(s.x, s.y, (8 + wave * 24) * scale, 0, Math.PI * 2);
      ctx.stroke();
      ctx.globalAlpha = alpha;
      ctx.fillStyle = "#e03131";
      ctx.beginPath();
      ctx.arc(s.x, s.y, 6 * scale, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }
    if (a.cue.kind === "send" && a.paths) {
      const color = a.cue.color || "#f08c00";
      const e = minJerk(a.p);
      const alpha = a.p > 0.88 ? (1 - a.p) / 0.12 : 1;
      for (const path of a.paths) {
        const head = toScreen(pointAt(path, e));
        const tail = toScreen(pointAt(path, Math.max(0, e - 0.14)));
        ctx.save();
        ctx.globalAlpha = alpha * 0.45;
        ctx.strokeStyle = color;
        ctx.lineCap = "round";
        ctx.lineWidth = 4 * scale;
        ctx.beginPath();
        ctx.moveTo(tail.x, tail.y);
        ctx.lineTo(head.x, head.y);
        ctx.stroke();
        ctx.globalAlpha = alpha * 0.22;
        ctx.fillStyle = color;
        ctx.beginPath();
        ctx.arc(head.x, head.y, 12 * scale, 0, Math.PI * 2);
        ctx.fill();
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        ctx.arc(head.x, head.y, 6 * scale, 0, Math.PI * 2);
        ctx.fill();
        ctx.strokeStyle = "#fff";
        ctx.lineWidth = 2 * scale;
        ctx.stroke();
        ctx.restore();
      }
    }
  }
}

/** 断行单位：中文一个字一个单位，其余按词；单位前面的空白跟着这个单位。 */
export function wrapUnits(text: string): string[] {
  return text.match(/\s*(?:[㐀-鿿豈-﫿]|[^\s㐀-鿿豈-﫿]+)|\s+$/g) ?? [text];
}

function wrap(ctx: CanvasRenderingContext2D, text: string, max: number): string[] {
  const lines: string[] = [];
  let cur = "";
  // 中文按字、其余按词断行。
  // 每个单位带上它前面的空白（"在 Dock" 的空格不能丢），换行时去掉行首的空白。
  for (const u of wrapUnits(text)) {
    if (ctx.measureText(cur + u).width > max && cur) {
      lines.push(cur.trimEnd());
      cur = u.trimStart();
    } else cur += u;
  }
  if (cur.trim()) lines.push(cur.trimEnd());
  return lines.slice(-2);
}

function drawCaption(ctx: CanvasRenderingContext2D, caption: string | null) {
  if (!caption) return;
  ctx.save();
  ctx.font = '500 28px -apple-system, "PingFang SC", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif';
  const lines = wrap(ctx, caption, VIDEO_W - 220);
  const lh = 38;
  const w = Math.max(...lines.map((l) => ctx.measureText(l).width)) + 44;
  const h = lines.length * lh + 18;
  const x = (VIDEO_W - w) / 2;
  const y = VIDEO_H - h - 22;
  ctx.fillStyle = "rgba(20, 20, 24, 0.82)";
  ctx.beginPath();
  ctx.roundRect(x, y, w, h, 12);
  ctx.fill();
  ctx.fillStyle = "#fff";
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  lines.forEach((l, i) => ctx.fillText(l, VIDEO_W / 2, y + 9 + lh * i + lh / 2));
  ctx.restore();
}

export interface ExportOptions {
  timeline: Timeline;
  files: Record<string, any>;
  background: string;
  dark: boolean;
  onProgress?: (p: number) => void;
  signal?: AbortSignal;
  /** 配音：每段 WAV 和它开始的时刻（秒）。 */
  audio?: readonly { t: number; bytes: ArrayBuffer }[];
  /** 每帧画之前换一下元素（HTML 卡片换成它的截图）。 */
  mapElements?: (els: Record<string, any>[]) => Record<string, any>[];
}

const AUDIO_RATE = 48_000;

/** 把每句配音摆到各自的时刻，混成一条。采样率由浏览器换算。 */
async function mixdown(lines: NonNullable<ExportOptions["audio"]>, seconds: number): Promise<AudioBuffer> {
  const ctx = new OfflineAudioContext(1, Math.ceil(seconds * AUDIO_RATE), AUDIO_RATE);
  for (const l of lines) {
    const src = ctx.createBufferSource();
    src.buffer = await ctx.decodeAudioData(l.bytes);
    src.connect(ctx.destination);
    src.start(l.t);
  }
  return ctx.startRendering();
}

export interface ExportResult {
  blob: Blob;
  /** 有配音，但这个环境编不了音频：导出的是无声的。 */
  muted: boolean;
}

/** 逐帧渲染并编码成 MP4。环境不支持 WebCodecs 编码时抛错（中文说明）。 */
export async function exportVideo(opts: ExportOptions): Promise<ExportResult> {
  const { timeline: tl } = opts;
  const codec = await getFirstEncodableVideoCodec(["avc", "vp9", "av1"], { width: VIDEO_W, height: VIDEO_H });
  if (!codec) throw new Error("这个环境不支持视频编码（WebCodecs），换个浏览器 / 宿主再试");
  const canvas = document.createElement("canvas");
  canvas.width = VIDEO_W;
  canvas.height = VIDEO_H;
  const ctx = canvas.getContext("2d")!;
  const target = new BufferTarget();
  const output = new Output({ format: new Mp4OutputFormat({ fastStart: "in-memory" }), target });
  const source = new CanvasSource(canvas, { codec, quality: new Quality("high") });
  output.addVideoTrack(source, { frameRate: FPS });
  const wantsAudio = !!opts.audio?.length;
  const audioCodec = wantsAudio
    ? await getFirstEncodableAudioCodec(["aac", "opus"], { numberOfChannels: 1, sampleRate: AUDIO_RATE, quality: new Quality("high") })
    : null;
  const sound = audioCodec ? new AudioBufferSource({ codec: audioCodec, quality: new Quality("high") }) : null;
  const mixed = sound ? await mixdown(opts.audio!, tl.duration) : null;
  if (sound) output.addAudioTrack(sound);
  await output.start();
  const segs = resolveCamera(tl, VIDEO_VIEW);
  const n = Math.max(1, Math.ceil(tl.duration * FPS));
  try {
    if (sound && mixed) {
      await sound.add(mixed);
      sound.close();
    }
    for (let i = 0; i <= n; i++) {
      if (opts.signal?.aborted) throw new DOMException("已取消", "AbortError");
      const t = i / FPS;
      const frame = tl.frameAt(t);
      const cam = cameraAt(segs, t);
      ctx.fillStyle = opts.background;
      ctx.fillRect(0, 0, VIDEO_W, VIDEO_H);
      const shown = frame.elements.filter((e) => !e.isDeleted && (e.opacity ?? 100) > 0);
      const els = opts.mapElements ? opts.mapElements(shown) : shown;
      if (els.length) {
        const shot = await exportToCanvas({
          elements: els as never,
          appState: { exportBackground: false, viewBackgroundColor: opts.background, exportWithDarkMode: opts.dark, exportScale: 1 } as never,
          files: opts.files as never,
          exportingFrame: cameraFrame(cam) as never,
          getDimensions: () => ({ width: VIDEO_W, height: VIDEO_H, scale: cam.zoom }),
        });
        ctx.drawImage(shot, 0, 0, VIDEO_W, VIDEO_H);
      }
      const ox = cam.cx - VIDEO_W / (2 * cam.zoom);
      const oy = cam.cy - VIDEO_H / (2 * cam.zoom);
      drawCues(ctx, frame.cues, (p) => ({ x: (p.x - ox) * cam.zoom, y: (p.y - oy) * cam.zoom }), Math.max(0.6, cam.zoom));
      drawCaption(ctx, frame.caption);
      await source.add(t, 1 / FPS);
      opts.onProgress?.(i / n);
    }
    await output.finalize();
  } catch (e) {
    await output.cancel().catch(() => {});
    throw e;
  }
  return { blob: new Blob([target.buffer!], { type: "video/mp4" }), muted: wantsAudio && !sound };
}

export async function blobToBase64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}
