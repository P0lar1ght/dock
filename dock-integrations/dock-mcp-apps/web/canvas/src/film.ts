// 出片：没有宿主、没有编辑器，页面自己拿剧本 → 要配音 → 逐帧画 → 编成 MP4 → 交回去。
//
// 由服务器的 `canvas_film`（src/canvas/film.rs）用本机 Chrome 无头打开 `canvas.html#film`，
// 剧本、配音、成品都走同一个回环地址；进度随时报回去。

import { exportToCanvas } from "@excalidraw/excalidraw";
import { envelope, mixdown, renderVideo, videoView } from "./exportVideo.ts";
import { materialize } from "./materialize.ts";
import { fontsChanged } from "./shapes.ts";
import { Show } from "./show.ts";
import type { MusicMood } from "./sound.ts";
import { ImageBank } from "./stage.ts";
import { actorOf, buildTimeline, latestRun, propOf, sentences, type El, type Timeline, type TimelineOptions, type TraceStep } from "./timeline.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
export interface FilmJob {
  trace: TraceStep[];
  files?: Record<string, any>;
  background?: string;
  width?: number;
  height?: number;
  music?: MusicMood;
  voice?: boolean;
  host?: boolean;
  /** 不出片，只出分镜图：每步一格。 */
  preview?: boolean;
  /** 分镜图只看这几步（从 1 数），每步多取几格。 */
  steps?: number[];
  /** 每帧画之前换一下元素（HTML 卡片换成它的截图）。 */
  mapElements?: (els: El[]) => El[];
}

const base = () => location.pathname.replace(/[^/]*$/, "");
const post = (path: string, body: BodyInit) => fetch(`${base()}${path}`, { method: "POST", body });
const report = (stage: string, p: number) => void post("progress", JSON.stringify({ stage, p })).catch(() => {});

/** 画面里会出现的所有字：先把字体叫齐，不然第一帧是别的字。 */
export async function loadFonts(texts: string[]): Promise<void> {
  const chars = [...new Set(texts.join(""))].join("") || "a";
  // Excalidraw 的字体是用到才注册的：让它画一次，手写体和中文子集就都进 document.fonts 了。
  await exportToCanvas({
    elements: [5, 8].map((fontFamily, i) => ({
      id: `f${i}`, type: "text", x: 0, y: i * 40, width: 10, height: 10, text: chars, originalText: chars, fontSize: 20, fontFamily, textAlign: "left", verticalAlign: "top", containerId: null, lineHeight: 1.25, autoResize: true,
      angle: 0, strokeColor: "#000", backgroundColor: "transparent", fillStyle: "solid", strokeWidth: 1, strokeStyle: "solid", roughness: 1, opacity: 100, groupIds: [], frameId: null, roundness: null, seed: 1, version: 1, versionNonce: 1, isDeleted: false, boundElements: null, updated: 1, link: null, locked: false, index: `a${i}`,
    })) as never,
    appState: { exportBackground: false } as never,
    files: null,
  }).catch(() => {});
  await Promise.all(["Excalifont", "Xiaolai", "Comic Shanns"].map((f) => document.fonts.load(`20px "${f}"`, chars).catch(() => [])));
  await document.fonts.ready;
  fontsChanged();
}

/** 一次讲解里所有要写出来的字。 */
export function wordsOf(run: readonly TraceStep[]): string[] {
  const out: string[] = [];
  const take = (v: unknown) => {
    if (typeof v === "string") out.push(v);
  };
  for (const r of run) {
    take(r.say);
    for (const b of r.beats ?? []) {
      take(b.cue?.text);
      take(b.cue?.as?.text);
      for (const e of [...(b.set ?? []), ...(b.setPending ?? [])] as any[]) {
        take(e.text);
        take(e.label?.text);
        take(e.customData?.dockProp?.text);
        take(e.customData?.dockActor?.holdText);
      }
    }
    for (const e of [...(r.base?.elements ?? []), ...(r.base?.pending ?? [])] as any[]) {
      take(e.text);
      take(e.label?.text);
      take(e.customData?.dockProp?.text);
    }
  }
  return out;
}

/** 这个人说话用什么嗓门：同一条配音，播快一点就尖、慢一点就沉。 */
const VOICES: Record<string, number> = {
  kid: 1.24, girl: 1.26, cat: 1.28, rabbit: 1.3, frog: 1.2, fox: 1.12, dog: 1.14, slime: 1.34, bug: 1.3, virus: 1.2, alien: 1.22, robot: 1.12, angel: 1.18, ghost: 1.1, clown: 1.12,
  woman: 1.13, designer: 1.1, teacher: 1.12, nurse: 1.13, queen: 1.1, support: 1.12, student: 1.08, granny: 1.06, graduate: 1.05,
  boss: 0.9, king: 0.88, bear: 0.85, panda: 0.92, chef: 0.93, grandpa: 0.9, wizard: 0.88, devil: 0.87, police: 0.93, pirate: 0.88, santa: 0.87, skeleton: 0.92, thief: 0.95,
};
const OBJECT_VOICE = 1.18;
/** 板上每个会说话的人 / 物件是什么嗓门。 */
export function voiceOf(run: readonly TraceStep[]): (who: string | null) => number {
  const rates = new Map<string, number>();
  const see = (e: any) => {
    const actor = actorOf(e);
    if (actor) rates.set(e.id, VOICES[actor.role] ?? 1);
    else if (propOf(e)) rates.set(e.id, OBJECT_VOICE);
  };
  for (const r of run) {
    for (const e of [...(r.base?.elements ?? []), ...(r.base?.pending ?? [])]) see(e);
    for (const b of r.beats ?? []) for (const e of [...(b.set ?? []), ...(b.setPending ?? [])]) see(e);
  }
  return (who) => (who ? (rates.get(who) ?? 1) : 1);
}

export interface Clip { bytes: ArrayBuffer; seconds: number; env: Float32Array; rate: number }
/** 一次讲解要念的每一句，谁念的。 */
export function linesOf(run: readonly TraceStep[]): { text: string; who: string | null }[] {
  return run.flatMap((r) => (typeof r.say === "string" && r.say.trim() ? sentences(r.say.trim()).map((text) => ({ text, who: typeof r.who === "string" && r.who !== "host" ? r.who : null })) : []));
}

/** 配音库：按「嗓门 + 句子」存，时间轴问长短和音量时按它答。 */
export class Voices {
  readonly clips = new Map<string, Clip>();
  private rate: (who: string | null) => number;
  constructor(run: readonly TraceStep[]) {
    this.rate = voiceOf(run);
  }
  private key = (text: string, who: string | null) => `${this.rate(who)}|${text}`;
  has(text: string, who: string | null): boolean {
    return this.clips.has(this.key(text, who));
  }
  get(text: string, who: string | null): Clip | undefined {
    return this.clips.get(this.key(text, who));
  }
  async add(text: string, who: string | null, bytes: ArrayBuffer, ac: BaseAudioContext): Promise<void> {
    const audio = await ac.decodeAudioData(bytes.slice(0));
    const rate = this.rate(who);
    this.clips.set(this.key(text, who), { bytes, seconds: audio.duration / rate, env: envelope(audio), rate });
  }
  readonly timing: TimelineOptions = {
    seconds: (s, who) => this.get(s, who)?.seconds,
    level: (s, at, who) => {
      const c = this.get(s, who);
      return c ? (c.env[Math.min(c.env.length - 1, Math.floor(at * 60 * c.rate))] ?? 0) : undefined;
    },
  };
  /** 时间轴上每一句在什么时候放。 */
  track(tl: Timeline): { t: number; d: number; bytes: ArrayBuffer; rate: number }[] {
    return tl.steps.flatMap((s, i) => s.sentences.flatMap((q) => {
      const c = this.get(q.text, tl.hosts[i]?.who ?? null);
      return c ? [{ t: q.t0, d: c.seconds, bytes: c.bytes, rate: c.rate }] : [];
    }));
  }
}

/** 剧本 → 时间轴 + 图片。 */
export function direct(run: readonly TraceStep[], files: Record<string, any> | undefined, timing: TimelineOptions = {}): { tl: Timeline; images: ImageBank } {
  const images = new ImageBank();
  images.add(files ?? {});
  const tl = buildTimeline(run, (pending, existing) => {
    const { made, touched, files } = materialize(pending, existing as never);
    images.add(files);
    return [...made, ...touched] as El[];
  }, timing);
  return { tl, images };
}

export interface Rendered { blob: Blob; poster: Blob; seconds: number; muted: boolean }

/** 剧本 → 成片。`say` 回一句话的 WAV（没有配音回 null）。 */
export async function makeFilm(job: FilmJob, say: (text: string, who: string | null) => Promise<ArrayBuffer | null>, onProgress: (stage: string, p: number) => void, signal?: AbortSignal): Promise<Rendered> {
  const run = latestRun(job.trace);
  if (!run.length) throw new Error("这一页还没有分步讲解：先用 canvas_run_steps 演一遍");
  const [W, H] = [job.width ?? 1920, job.height ?? 1080];
  onProgress("字体", 0);
  await loadFonts(wordsOf(run));

  // 配音：一句一句要，边要边报；真实长度定时间，起伏定嘴型。
  const voices = new Voices(run);
  if (job.voice !== false) {
    const lines = linesOf(run);
    const ac = new OfflineAudioContext(1, 48_000, 48_000);
    let done = 0;
    // 两路一起要，前后衔接快一点。
    const queue = [...lines];
    const worker = async () => {
      for (let j = queue.shift(); j; j = queue.shift()) {
        if (signal?.aborted) return;
        if (!voices.has(j.text, j.who)) {
          const bytes = await say(j.text, j.who);
          if (bytes) await voices.add(j.text, j.who, bytes, ac);
        }
        onProgress("配音", ++done / lines.length);
      }
    };
    await Promise.all([worker(), worker()]);
  }

  const { tl, images } = direct(run, job.files, voices.timing);
  await images.ready();
  const show = new Show(tl, videoView(W, H), images, {
    background: job.background ?? "#fffefb", caption: true, paper: true, host: job.host, mapElements: job.mapElements,
  });
  onProgress("声音", 0);
  const audio = await mixdown({ voice: voices.track(tl), sounds: tl.sounds, music: job.music ?? "bright" }, tl.duration).catch(() => null);
  const { blob, muted } = await renderVideo({ width: W, height: H, seconds: tl.duration, audio, signal, draw: (ctx, t) => void show.draw(ctx, t), onProgress: (p) => onProgress("画面", p) });
  return { blob, poster: await posterOf(show, tl.duration, W, H), seconds: tl.duration, muted };
}

/** 分镜图每张最多几格、几列。 */
const SHEET = { cols: 3, cells: 12, width: 640 };
/** 指定了看哪几步：每步取几格。 */
const PER_STEP = 6;
/** 一步里最说明问题的一刻：后半段，画完了，特效正热闹（只取最后一帧会刚好错过那把火）。 */
function bestLook(tl: Timeline, start: number, end: number): number {
  const last = Math.max(start, end - 0.12);
  let best = { t: last, score: -Infinity };
  for (let i = 0; i <= 12; i++) {
    const t = last - ((last - start) * 0.55 * i) / 12;
    const undrawn = tl.pens.filter((p) => p.t0 >= start && p.t0 < end && p.t1 + 0.1 > t).length;
    const fx = tl.frameAt(t).cues.filter((c) => (c.cue.kind === "fx" || c.cue.kind === "bubble" || (c.cue.kind === "send" && !!c.cue.as)) && c.p > 0.2 && c.p < 0.8).length;
    const score = Math.min(2, fx) - undrawn * 3 - i * 0.03;
    if (score > best.score) best = { t, score };
  }
  return best.t;
}

/** 出片前先看看：每步一格（指定了步数就每步多格），左上角标第几步、第几秒。 */
export async function makeSheets(job: FilmJob): Promise<{ sheets: Blob[]; seconds: number }> {
  const run = latestRun(job.trace);
  if (!run.length) throw new Error("这一页还没有分步讲解：先用 canvas_run_steps 演一遍");
  const [W, H] = [job.width ?? 1920, job.height ?? 1080];
  await loadFonts(wordsOf(run));
  const { tl, images } = direct(run, job.files);
  await images.ready();
  const show = new Show(tl, videoView(W, H), images, { background: job.background ?? "#fffefb", caption: true, paper: true, host: job.host });
  const only = job.steps?.filter((n) => n >= 1 && n <= tl.steps.length) ?? [];
  const shots = (only.length ? only : tl.steps.map((_, i) => i + 1)).flatMap((n) => {
    const s = tl.steps[n - 1];
    const at = only.length ? Array.from({ length: PER_STEP }, (_, i) => s.start + ((s.end - s.start) * (i + 0.6)) / PER_STEP) : [bestLook(tl, s.start, s.end)];
    return at.map((t) => ({ n, t }));
  });
  const frame = document.createElement("canvas");
  frame.width = W;
  frame.height = H;
  const fx = frame.getContext("2d")!;
  const [w, h] = [SHEET.width, Math.round((SHEET.width * H) / W)];
  const sheets: Blob[] = [];
  for (let i = 0; i < shots.length; i += SHEET.cells) {
    const part = shots.slice(i, i + SHEET.cells);
    const cols = Math.min(SHEET.cols, part.length);
    const c = document.createElement("canvas");
    c.width = cols * (w + 8) + 8;
    c.height = Math.ceil(part.length / cols) * (h + 8) + 8;
    const ctx = c.getContext("2d")!;
    ctx.fillStyle = "#212529";
    ctx.fillRect(0, 0, c.width, c.height);
    ctx.imageSmoothingQuality = "high";
    part.forEach(({ n, t }, k) => {
      const [x, y] = [8 + (k % cols) * (w + 8), 8 + Math.floor(k / cols) * (h + 8)];
      fx.setTransform(1, 0, 0, 1, 0, 0);
      fx.globalAlpha = 1;
      show.draw(fx, t);
      ctx.drawImage(frame, x, y, w, h);
      const tag = `${n} · ${t.toFixed(1)}s`;
      ctx.font = `600 17px -apple-system, sans-serif`;
      ctx.fillStyle = "rgba(33, 37, 41, 0.82)";
      ctx.fillRect(x, y, ctx.measureText(tag).width + 16, 26);
      ctx.fillStyle = "#ffffff";
      ctx.textBaseline = "middle";
      ctx.fillText(tag, x + 8, y + 14);
    });
    sheets.push(await new Promise<Blob>((r) => c.toBlob((b) => r(b!), "image/jpeg", 0.85)));
    report("分镜", Math.min(1, (i + SHEET.cells) / shots.length));
  }
  return { sheets, seconds: tl.duration };
}

/** 封面：挑画面最满的一刻。 */
async function posterOf(show: Show, seconds: number, W: number, H: number): Promise<Blob> {
  const c = document.createElement("canvas");
  c.width = W;
  c.height = H;
  const ctx = c.getContext("2d")!;
  let best = { t: seconds * 0.5, n: -1 };
  for (let i = 1; i < 24; i++) {
    const t = (seconds * i) / 24;
    const f = show.tl.frameAt(t);
    const cam = show.cam(t);
    const n = f.elements.filter((e) => Math.abs(e.x - cam.cx) < W / 2 / cam.zoom && Math.abs(e.y - cam.cy) < H / 2 / cam.zoom).reduce((k, e) => k + (actorOf(e) ? 4 : propOf(e) ? 2 : 1), 0);
    if (n > best.n) best = { t, n };
  }
  show.draw(ctx, best.t);
  return new Promise((r) => c.toBlob((b) => r(b!), "image/png"));
}

/** 无头页面的入口。 */
export async function runFilm(): Promise<void> {
  try {
    const job = (await (await fetch(`${base()}job.json`)).json()) as FilmJob;
    if (job.preview) {
      const { sheets, seconds } = await makeSheets(job);
      for (const b of sheets) await post("sheet.jpg", b);
      await post(`done?seconds=${seconds.toFixed(2)}`, "");
      return;
    }
    let last = 0;
    const out = await makeFilm(job, async (text, who) => {
      const r = await post("speech", JSON.stringify({ text, who }));
      return r.ok ? r.arrayBuffer() : null;
    }, (stage, p) => {
      const now = performance.now();
      if (p > 0 && p < 1 && now - last < 400) return;
      last = now;
      report(stage, p);
    });
    await post("poster.png", out.poster);
    await post(`film.mp4?seconds=${out.seconds.toFixed(2)}&muted=${out.muted ? 1 : 0}`, out.blob);
  } catch (e) {
    await post("error", String((e as Error)?.message ?? e)).catch(() => {});
  }
}

/** 给测试和预览：搭好演出，按时刻取帧。 */
export async function preview(job: FilmJob): Promise<{ seconds: number; steps: number[]; shot: (t: number) => string }> {
  const run = latestRun(job.trace);
  const [W, H] = [job.width ?? 1280, job.height ?? 720];
  await loadFonts(wordsOf(run));
  const { tl, images } = direct(run, job.files);
  await images.ready();
  const show = new Show(tl, videoView(W, H), images, { background: job.background ?? "#fffefb", caption: true, paper: true, host: job.host });
  const c = document.createElement("canvas");
  c.width = W;
  c.height = H;
  const ctx = c.getContext("2d")!;
  return { seconds: tl.duration, steps: tl.steps.map((s) => s.start), shot: (t) => { ctx.setTransform(1, 0, 0, 1, 0, 0); show.draw(ctx, t); return c.toDataURL("image/png"); } };
}
