// 施工回放的时间轴：服务器的回放记录（scene.trace，见 src/canvas/steps.rs）→ 任意时刻的画面。
//
// - 每个元素一条轨道（若干段：画进来 / 登场 / 补间 / 沿路径走 / 退场），某一时刻的画面 = 每条轨道在那一刻的样子，
//   所以能随意拖进度、倍速、逐帧导出视频；元素本身是终态，「画到几成、摆什么姿势、正在怎么动」放在 `live` 里，由 stage.ts 画；
// - 时间按配音的真实长度排（opts.seconds），没有配音就按字幕估算朗读时长：`at` 是 say 里的一个词，念到它时动作开始；
// - 镜头：每步默认框住这一步画的东西（已经看得见就不动），`camera` / `focus` 提示指定看哪；
// - 纯函数：不碰 Excalidraw（骨架画成完整元素由调用方注入 `materialize`），Node 自带 test 直接跑。
//
// 动画手法参考 Drawcast 的 src/player/compile.ts（MIT，Copyright (c) 2026 Jude Gao）。

import { chatter, fxSeconds, isFx, isMotion, motionSeconds } from "dock-core/sketch";
import { clamp, lerp, lerpColor, minJerk, pointAt, polylineLength, progress, type Pt } from "./motion.ts";
import { plotPoints, type PlotMeta } from "./plotfn.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
type Rec = Record<string, any>;
export type El = Rec & { id: string; type: string };

export interface Cue {
  kind: "focus" | "camera" | "pulse" | "point" | "send" | "motion" | "fx" | "bubble";
  /** motion：怎么动；fx：什么特效；bubble：哪种气泡。 */
  motion?: string;
  fx?: string;
  r?: number;
  style?: "speech" | "thought" | "shout" | "whisper";
  text?: string;
  /** send：递的是什么东西（没有 = 一个光点）；抛多高（0 = 沿线走）。 */
  as?: { kind: string; text?: string; color?: string; mood?: string };
  arc?: number;
  ids?: string[];
  id?: string;
  x?: number;
  y?: number;
  arrows?: string[];
  from?: string;
  to?: string;
  arrowId?: string;
  path?: number[][];
  reverse?: boolean;
  color?: string;
  durationMs?: number;
  fit?: string[] | "all";
  padding?: number;
  rect?: { x: number; y: number; width: number; height?: number };
}

export interface Beat {
  op: string;
  at?: string | number;
  duration?: number;
  /** 怎么登场：draw（一笔笔画，默认）/ fade / none / pop / drop / grow / fly / walk。 */
  enter?: string;
  /** 删掉的怎么退场：erase（擦掉，默认）/ fade / pop / poof / fly / walk。 */
  exit?: string;
  /** move：怎么过去（walk / run / jump / fly / slide）。 */
  how?: string;
  set?: El[];
  setPending?: Rec[];
  drop?: string[];
  cue?: Cue;
  path?: number[][];
  target?: string;
}

/** 一场：板上的一块地方（自己的坐标系），换场时镜头整个换过去。 */
export interface SceneRef {
  id: string;
  title?: string;
  backdrop?: string;
  x: number;
  y: number;
  width: number;
  height: number;
  /** page（翻页，默认）/ pan（镜头移过去）/ wipe / iris / fade / cut。 */
  transition?: string;
}

/** 画板上的人：customData.dockActor。 */
export interface ActorSpec {
  role: string;
  look?: Record<string, unknown>;
  pose?: string;
  mood?: string;
  hold?: string | null;
  holdText?: string;
  emote?: string;
  flip?: boolean;
}
/** 画板上的物件：customData.dockProp。 */
export interface PropSpec {
  kind: string;
  state?: string;
  level?: number;
  color?: string;
  text?: string;
  mood?: string;
  flip?: boolean;
}
/** 一场戏的背景：customData.dockBackdrop。 */
export const backdropOf = (e: El | null | undefined): string | null => (typeof e?.customData?.dockBackdrop === "string" ? e.customData.dockBackdrop : null);
export const actorOf = (e: El | null | undefined): ActorSpec | null => (e?.customData?.dockActor as ActorSpec | undefined) ?? null;
export const propOf = (e: El | null | undefined): PropSpec | null => (e?.customData?.dockProp as PropSpec | undefined) ?? null;

export interface TraceStep {
  v?: number;
  /** 这一步谁在说：板上某个人的 id；没有 = 主持（Dock 自己）。 */
  who?: string;
  /** 主持这一步的姿势 / 情绪；false = 这一步不出场。 */
  host?: { pose?: string; mood?: string } | false;
  scene?: SceneRef;
  runId: string;
  targetRev: number;
  step: number;
  total: number;
  say?: string | null;
  pause?: number;
  duration?: number;
  beats?: Beat[];
  base?: { elements: El[]; pending: Rec[] };
  order?: string[];
  /** 旧格式（v1）：每步一份整板快照 + 导演提示。 */
  elements?: El[];
  pending?: Rec[];
  cues?: Cue[];
}

/** 骨架 → 完整元素（含它带出来的标签、补上绑定的现有元素）。 */
export type Materialize = (pending: Rec[], existing: readonly El[]) => El[];

export interface Rect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface ActiveCue {
  cue: Cue;
  /** 0..1 */
  p: number;
  /** 从开始到现在几秒。 */
  t: number;
  /** send：每个点走的路径（画布坐标）。 */
  paths?: Pt[][];
  /** point：指的那个点。 */
  target?: Pt;
}

export interface CameraTarget {
  /** 这一步结束时所有看得见的东西。 */
  all: Rect | null;
  /** 这一步画 / 改的东西。 */
  focus: Rect | null;
  /** camera / focus 提示指定的区域。 */
  explicit: Rect | null;
  padding: number;
  /** 换到这一场：镜头框住整场，用什么转场。 */
  scene?: SceneRef;
}

export interface CameraKey {
  t0: number;
  t1: number;
  target: CameraTarget;
}

/** 一个人此刻的动态（姿势过渡、走路、说话、朝向）。 */
export interface ActorLive {
  /** 摆现在这个姿势 / 情绪多久了；之前是什么样。 */
  since: number;
  from: ActorSpec | null;
  /** 走到哪了：迈步的相位（弧度）和起劲程度；怎么走。 */
  walk: { phase: number; amount: number; how: string } | null;
  /** 嘴张多大（0 = 没在说）。 */
  talk: number;
  /** 正在说话（含句子之间换气）：第几句。 */
  line: number | null;
  /** 朝向：1 右、−1 左，转身时从一边过到另一边。 */
  dir: number;
}
export interface Live {
  /** 画到几成（没有 = 画完了）。 */
  draw?: number;
  enter?: { how: string; u: number };
  exit?: { how: string; u: number };
  motions?: { kind: string; u: number; t: number }[];
  actor?: ActorLive;
}
/** 正在念的一句。 */
export interface Speaking {
  who: string | null;
  text: string;
  /** 第几句（整次讲解里数）。 */
  line: number;
  t0: number;
  t1: number;
  /** 声音多大（0–1）。 */
  level: number;
}
/** 声音：什么时候该响什么（配乐器用）。 */
export interface SoundCue {
  t: number;
  /** 持续多久（铅笔沙沙、走路）。 */
  d: number;
  kind: string;
}

export interface Frame {
  elements: El[];
  live: Map<string, Live>;
  speaking: Speaking | null;
  caption: string | null;
  /** 正在第几步（0 起；还没开始为 -1）。 */
  step: number;
  cues: ActiveCue[];
}

export interface StepInfo {
  say: string;
  start: number;
  end: number;
  sentences: { text: string; t0: number; t1: number }[];
}

export interface Timeline {
  duration: number;
  steps: StepInfo[];
  camera: CameraKey[];
  /** 播放开始前的画面（施工前的场景）。 */
  initial: Rect | null;
  /** 笔在什么时候画什么（主持的小人跟着它走）。 */
  pens: { t0: number; t1: number; el: El }[];
  sounds: SoundCue[];
  scenes: { t: number; scene: SceneRef }[];
  /** 这个元素属于哪一场（在哪场里登场的）；场外的没有。 */
  homeOf(id: string): string | null;
  /** 这一场从头到尾放过哪些物件。 */
  placed(scene: string): ReadonlySet<string>;
  /** 每一步主持怎么站（没指定的按说的话来）。 */
  hosts: { t0: number; t1: number; host: TraceStep["host"]; who: string | null }[];
  frameAt(t: number): Frame;
}

// ---- 时间常数（秒）----

const LEAD_IN = 0.5;
const STEP_GAP = 0.35;
/** 换场：转场从上一步说完就开始，走这么久新的一步才开口。 */
const SCENE_GAP = 0.6;
const TAIL = 1.0;
const FADE = 0.4;
const UPDATE = 0.5;
const ALONG = 1.2;
/** 画完一样、笔挪到下一样要一点时间。 */
const HOP = 0.1;
/** 走路 / 跑步多快（画布像素 / 秒）。 */
const WALK_SPEED = 300;
const RUN_SPEED = 620;
/** 走一整圈（左右各一步）迈多远。 */
const STRIDE = 118;
const TURN = 0.22;
const ENTER: Record<string, number> = { pop: 0.5, drop: 0.65, grow: 0.55, fly: 0.9, fade: 0.4 };
const EXIT: Record<string, number> = { erase: 0.5, fade: 0.4, pop: 0.35, poof: 0.6, fly: 0.8 };
const CAMERA = 0.8;
const PULSE = 0.7;
const POINT = 1.1;
const SEND_SPEED = 700;
const SEND_TIME: [number, number] = [0.45, 1.6];
const SECONDS_PER_CHAR = 0.025;
/** 一拍里依次画进来的东西，总共最多这么久（再多就整体加快）。 */
const MAX_DRAW_BEAT = 3.5;
export const SENTENCE_GAP = 0.28;

// ---- 字幕：分词、估时（与服务器 steps.rs 同规则）----

const isCjk = (c: string) => /[㐀-䶿一-鿿豈-﫿]/.test(c);

export function tokens(s: string): string[] {
  const out: string[] = [];
  let cur = "";
  const chars = [...s.toLowerCase().replace(/[‘’]/g, "'")];
  chars.forEach((c, i) => {
    if (isCjk(c)) {
      if (cur) out.push(cur);
      cur = "";
      out.push(c);
    } else if (/[\p{L}\p{N}]/u.test(c) || (c === "'" && cur && /\p{L}/u.test(chars[i + 1] ?? ""))) {
      cur += c;
    } else if (cur) {
      out.push(cur);
      cur = "";
    }
  });
  if (cur) out.push(cur);
  return out;
}

export function tokenLength(t: string): number {
  if (t.length === 1 && isCjk(t)) return 1;
  if (/^\d+$/.test(t)) return t.length * 1.6;
  const groups = t.replace(/e$/, "").match(/[aeiouy]+/g);
  return Math.max(1, groups?.length ?? 1);
}

const syllables = (s: string) => tokens(s).reduce((n, t) => n + tokenLength(t), 0);

/** 句子（字幕一次显示一句）。 */
/** 为了念对而拆开写的缩写（「D N S」），写到画面上要合回去。 */
export const unspell = (s: string): string => s.replace(/(?<![A-Za-z])[A-Z](?: [A-Z])+(?![A-Za-z])/g, (m) => m.replace(/ /g, ""));

export function sentences(say: string): string[] {
  // 夹在字母数字中间的点不是句号：dock.dev、3.14。
  const parts = say.match(/(?:[^.!?。！？…\n]|[.!?](?=[A-Za-z0-9]))+[.!?。！？…]*["'”’）)]*/g) ?? [say];
  const out = parts.map((p) => p.trim()).filter((p) => tokens(p).length > 0);
  // 太短的（"Yes." "Dr."）并到前一句。
  const merged: string[] = [];
  for (const p of out) {
    if (merged.length && syllables(p) < 3) merged[merged.length - 1] += (isCjk(p[0]) ? "" : " ") + p;
    else merged.push(p);
  }
  return merged.length ? merged : [say];
}

/** 一行字幕最多多宽（中文算 1，其余算半个）。再长就分成几段依次出，不叠成两行去压脚下的名字。 */
const CAPTION_WIDTH = 30;
const wide = (s: string) => [...s].reduce((n, c) => n + (isCjk(c) || /[，。！？、；：（）「」]/.test(c) ? 1 : 0.52), 0);
/** 长句子断成几段字幕：先在标点处断，一小句还太长就在中间的空格 / 字之间断。 */
export function captionPieces(text: string, max = CAPTION_WIDTH): string[] {
  if (wide(text) <= max) return [text];
  const clauses = text.match(/(?:[^，、；：,;:—]|[,:](?=\S))+[，、；：,;:—]*\s*/g) ?? [text];
  const units = clauses.flatMap((c) => {
    if (wide(c) <= max) return [c];
    // 一小句自己就太长：分成差不多长的几截。
    const words = c.match(/\s*(?:[㐀-鿿]|[^\s㐀-鿿]+)/g) ?? [c];
    const each = wide(c) / Math.ceil(wide(c) / max);
    const out = [""];
    for (const w of words) {
      if (out.at(-1) && wide(out.at(-1)! + w) > each + 1.5) out.push("");
      out[out.length - 1] += w;
    }
    return out;
  });
  // 贪着放会剩一小截尾巴：按总长分成几行，每行尽量一样长。
  const lines = Math.ceil(wide(text) / max);
  const target = wide(text) / lines;
  const out = [""];
  for (const u of units) {
    const cur = out.at(-1)!;
    if (cur && (wide(cur + u) > max || (wide(cur) >= target * 0.8 && wide(cur + u) > target * 1.25))) out.push("");
    out[out.length - 1] += u;
  }
  return out.map((s) => s.trim()).filter(Boolean);
}

/** 念到几成（0–1）时该出哪一段字幕。 */
function pieceAt(text: string, u: number): string {
  const parts = captionPieces(text);
  if (parts.length === 1) return text;
  const len = parts.map((p) => syllables(p) + 0.6);
  let left = clamp(u, 0, 1) * len.reduce((a, b) => a + b, 0);
  for (let i = 0; i < parts.length; i++) {
    left -= len[i];
    if (left < 0) return parts[i];
  }
  return parts[parts.length - 1];
}

/** 一句话大约念多久。 */
export const sentenceSeconds = (s: string) => 0.3 + syllables(s) / 4.2;

export function speechSeconds(say: string): number {
  const ss = sentences(say);
  return ss.reduce((n, s) => n + sentenceSeconds(s), 0) + SENTENCE_GAP * Math.max(0, ss.length - 1);
}

function findPhrase(phrase: string[], hay: string[], from: number): number {
  if (!phrase.length) return -1;
  for (let i = from; i <= hay.length - phrase.length; i++) {
    if (phrase.every((w, k) => hay[i + k] === w)) return i;
  }
  return -1;
}

// ---- 几何 ----

const num = (v: unknown, d = 0) => (typeof v === "number" && Number.isFinite(v) ? v : d);

function absPoints(e: El): Pt[] | null {
  if (!Array.isArray(e.points) || e.points.length < 2) return null;
  return e.points.map((p: number[]) => ({ x: num(e.x) + num(p[0]), y: num(e.y) + num(p[1]) }));
}

export function boxOf(e: El): Rect {
  const pts = absPoints(e);
  if (pts) {
    const xs = pts.map((p) => p.x);
    const ys = pts.map((p) => p.y);
    const x = Math.min(...xs);
    const y = Math.min(...ys);
    return { x, y, width: Math.max(...xs) - x, height: Math.max(...ys) - y };
  }
  return { x: num(e.x), y: num(e.y), width: Math.abs(num(e.width)), height: Math.abs(num(e.height)) };
}

export function union(rects: readonly Rect[]): Rect | null {
  if (!rects.length) return null;
  const x = Math.min(...rects.map((r) => r.x));
  const y = Math.min(...rects.map((r) => r.y));
  const r = Math.max(...rects.map((r) => r.x + r.width));
  const b = Math.max(...rects.map((r) => r.y + r.height));
  return { x, y, width: r - x, height: b - y };
}

const center = (r: Rect): Pt => ({ x: r.x + r.width / 2, y: r.y + r.height / 2 });

const parentOf = (e: El): string | null =>
  (typeof e.containerId === "string" && e.containerId) || (typeof e.customData?.dockStampPart === "string" ? e.customData.dockStampPart : null);

const visible = (e: El) => !e.isDeleted && num(e.opacity, 100) > 0;

// ---- 轨道 ----

type Mode = "cut" | "enter" | "tween" | "along" | "remove";

interface Seg {
  t0: number;
  t1: number;
  mode: Mode;
  from: El | null;
  to: El | null;
  path?: Pt[];
  /** enter / remove：怎么登场、退场；along：怎么走。 */
  how?: string;
  /** 叠在还没演完的上一段上：只接管 `keys` 这几个属性（到 `front` 演完），其余照下面那段走。 */
  under?: Seg;
  keys?: string[];
  front?: number;
}

/** 不影响画面的字段：只改它们的变化（比如箭头连上来，boundElements 多一项）不用演。 */
const QUIET = new Set(["version", "versionNonce", "updated", "seed", "boundElements", "index", "customData", "link", "locked", "frameId"]);
/** 人物、物件的那张静止图片换了：画面由舞台按样子现画，不是换图。 */
const FIGURE_FILE = new Set(["fileId", "status", "scale"]);

/** 两个状态之间变了的字段（不算版本号之类）。 */
function changedKeys(a: El, b: El): string[] {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  return [...keys].filter((k) => k !== "version" && k !== "versionNonce" && k !== "updated" && k !== "seed" && JSON.stringify(a[k]) !== JSON.stringify(b[k]));
}

interface CueSeg {
  t0: number;
  t1: number;
  cue: Cue;
}

/** 元素画出来要多久。 */
function drawSeconds(e: El): number {
  // 字越大写得越慢：手要走的路长。
  if (e.type === "text") return clamp([...String(e.originalText ?? e.text ?? "")].length * (SECONDS_PER_CHAR + num(e.fontSize, 20) * 0.0011), 0.3, 2.8);
  if (backdropOf(e)) return 0.9;
  if (actorOf(e)) return 1.25;
  if (propOf(e)) return clamp(0.45 + Math.hypot(num(e.width), num(e.height)) / 900, 0.55, 1);
  if (e.type === "image") return clamp(0.4 + Math.hypot(num(e.width), num(e.height)) / 1200, 0.5, 1.1);
  if (e.type === "embeddable") return FADE;
  const pts = absPoints(e);
  if (pts) {
    const len = polylineLength(pts);
    return e.type === "freedraw" ? clamp(len / 700, 0.35, 2.2) : clamp(0.3 + len / 1100, 0.35, 1.4);
  }
  return clamp(0.35 + (num(e.width) + num(e.height)) / 1500, 0.45, 1);
}

function withPoints(e: El, abs: Pt[]): El {
  const x0 = abs[0]?.x ?? num(e.x);
  const y0 = abs[0]?.y ?? num(e.y);
  const rel = abs.map((p) => [p.x - x0, p.y - y0]);
  const xs = rel.map((p) => p[0]);
  const ys = rel.map((p) => p[1]);
  return {
    ...e,
    x: x0,
    y: y0,
    points: rel,
    width: Math.max(...xs) - Math.min(...xs),
    height: Math.max(...ys) - Math.min(...ys),
  };
}

const NUMERIC = ["x", "y", "width", "height", "opacity", "angle", "strokeWidth", "fontSize"];
const COLORS = ["strokeColor", "backgroundColor"];

/** 补间：数值、颜色、点、函数图像的参数，文字一半时换。 */
function tween(a: El, b: El, u: number): El {
  const k = minJerk(u);
  const out: El = { ...(k < 0.5 ? a : b) };
  for (const key of NUMERIC) {
    if (typeof a[key] === "number" && typeof b[key] === "number") out[key] = lerp(a[key], b[key], k);
  }
  for (const key of COLORS) {
    if (typeof a[key] === "string" && typeof b[key] === "string") out[key] = lerpColor(a[key], b[key], k);
  }
  const pa = a.customData?.dockPlot as PlotMeta | undefined;
  const pb = b.customData?.dockPlot as PlotMeta | undefined;
  if (pa && pb && pa.fn === pb.fn && typeof pa.p === "number" && typeof pb.p === "number" && pa.p !== pb.p) {
    // 参数在动：按函数逐帧重算（框也一起插值）。
    const box = {
      x: lerp(pa.box.x, pb.box.x, k),
      y: lerp(pa.box.y, pb.box.y, k),
      width: lerp(pa.box.width, pb.box.width, k),
      height: lerp(pa.box.height, pb.box.height, k),
    };
    const pts = plotPoints({ ...pb, box }, lerp(pa.p, pb.p, k));
    if (pts) return { ...withPoints(out, pts), opacity: out.opacity };
  }
  const ap = absPoints(a);
  const bp = absPoints(b);
  if (ap && bp && ap.length === bp.length) {
    return { ...withPoints(out, ap.map((p, i) => ({ x: lerp(p.x, bp[i].x, k), y: lerp(p.y, bp[i].y, k) }))), opacity: out.opacity };
  }
  const textChanged = a.type === "text" && b.type === "text" && a.text !== b.text;
  if (textChanged) {
    // 旧字淡出、新字淡入。
    const base = num(k < 0.5 ? a.opacity : b.opacity, 100);
    out.opacity = base * Math.abs(1 - 2 * k);
  }
  if (a.type === "image" && b.type === "image" && a.fileId !== b.fileId && !actorOf(b) && !propOf(b)) {
    out.opacity = num(k < 0.5 ? a.opacity : b.opacity, 100) * Math.abs(1 - 2 * k);
  }
  return out;
}

/** 这一段在 `t` 时的元素（终态的几何，补间 / 走路时是中间位置）。 */
function sample(seg: Seg, t: number): El | null {
  if (t >= seg.t1) return seg.to;
  if (seg.under && seg.keys) {
    // 叠加段：底下那段接着演，这一段只改它自己的那几个属性。
    const base = sample(seg.under, t) ?? seg.to;
    const front = sample({ ...seg, under: undefined, keys: undefined, t1: seg.front ?? seg.t0 }, t);
    if (!base || !front) return front ?? base;
    const out: El = { ...base };
    for (const k of seg.keys) out[k] = front[k];
    if (seg.mode === "along") {
      out.x = front.x;
      out.y = front.y;
    }
    return out;
  }
  const u = progress(t, seg.t0, seg.t1);
  switch (seg.mode) {
    case "cut":
    case "enter":
      return seg.to;
    case "remove":
      return seg.from;
    case "tween":
      return seg.from && seg.to ? tween(seg.from, seg.to, u) : seg.to;
    case "along": {
      if (!seg.to) return null;
      const base = seg.from ? tween(seg.from, seg.to, u) : seg.to;
      const p = pointAt(seg.path ?? [], strideEase(u, seg.how));
      return { ...base, x: p.x - num(base.width) / 2, y: p.y - num(base.height) / 2 };
    }
  }
}

/** 走路匀速、两头稍缓；别的东西挪过去是钟形速度。 */
const strideEase = (u: number, how?: string) => (how === "walk" || how === "run" || how === "sneak" ? clamp(u + 0.05 * Math.sin(Math.PI * 2 * (u - 0.5)) * (how === "run" ? 0.4 : 1), 0, 1) : minJerk(u));

/** 登场 / 退场 / 画到几成：顺着叠加段往下找正在演的那一段。 */
function phaseOf(seg: Seg | undefined, t: number): Live {
  for (let s = seg; s; s = s.under) {
    if (s.mode === "enter" && t < s.t1) {
      const u = progress(t, s.t0, s.t1);
      return s.how === "draw" ? { draw: u } : { enter: { how: s.how ?? "fade", u } };
    }
    if (s.mode === "remove") return { exit: { how: s.how ?? "fade", u: progress(t, s.t0, s.t1) } };
  }
  return {};
}

const same = (a: El, b: El) => {
  if (a === b) return true;
  const ka = Object.keys(a);
  if (ka.length !== Object.keys(b).length) return false;
  return ka.every((k) => k === "version" || k === "versionNonce" || k === "updated" || k === "seed" || JSON.stringify(a[k]) === JSON.stringify(b[k]));
};

function cueSeconds(cue: Cue, state: Map<string, El>): number {
  if (typeof cue.durationMs === "number") return cue.durationMs / 1000;
  switch (cue.kind) {
    case "pulse":
      return PULSE;
    case "point":
      return POINT;
    case "motion":
      return cue.motion && isMotion(cue.motion) ? motionSeconds(cue.motion) : 0.8;
    case "fx":
      return cue.fx && isFx(cue.fx) ? fxSeconds(cue.fx) : 1.2;
    case "bubble":
      return clamp(1.1 + syllables(cue.text ?? "") / 5, 1.6, 6);
    case "send": {
      const lens = (cue.arrows ?? []).map((id) => {
        const e = state.get(id);
        const pts = e && absPoints(e);
        return pts ? polylineLength(pts) : 400;
      });
      if (cue.path) lens.push(polylineLength(cue.path.map(([x, y]) => ({ x, y }))));
      return clamp(Math.max(400, ...lens) / SEND_SPEED, ...SEND_TIME);
    }
    default:
      return CAMERA;
  }
}

/** v1 记录（整板快照）→ 一拍：和上一步比，新的画进来、变的补间、没了的淡出；提示按顺序接在后面。 */
function legacyBeats(rec: TraceStep, materialize: Materialize, state: Map<string, El>): Beat[] {
  const elements = (rec.elements ?? []) as El[];
  const made = materialize(rec.pending ?? [], elements);
  const byId = new Map<string, El>();
  for (const e of [...elements, ...made]) if (!e.isDeleted) byId.set(e.id, e);
  const set = [...byId.values()].filter((e) => !state.has(e.id) || !same(state.get(e.id)!, e));
  const drop = [...state.keys()].filter((id) => !byId.has(id));
  const beats: Beat[] = [{ op: "edit", set, drop }];
  for (const cue of rec.cues ?? []) beats.push({ op: cue.kind, cue });
  return beats;
}

export interface TimelineOptions {
  /** 这句配音真正有多长（秒）；没有配音回 `undefined`，按字数估。 */
  seconds?: (sentence: string, who: string | null) => number | undefined;
  /** 这句配音在第几秒声音多大（0–1）：嘴跟着张合。没有就按音节节奏估。 */
  level?: (sentence: string, at: number, who: string | null) => number | undefined;
}

/** 一次施工里要念的所有句子，按先后；`from` 起的那一步开始。 */
export const spokenLines = (run: readonly TraceStep[], from = 0): string[] =>
  run.slice(Math.max(0, from)).flatMap((r) => (typeof r.say === "string" && r.say.trim() ? sentences(r.say.trim()) : []));

/** 换了一条时间轴（配音到了，句子变长变短）：旧的时刻对应到新的哪里。同一步、同样的进度。 */
export function remapTime(from: Timeline, to: Timeline, t: number): number {
  const k = stepAt(from, t);
  const a = from.steps[k];
  const b = to.steps[k];
  if (!a || !b) return t;
  if (t >= a.end) return Math.min(to.duration, b.end + (t - a.end));
  return b.start + ((t - a.start) * (b.end - b.start)) / (a.end - a.start);
}

/** 站一会儿就该收的姿势（挥手不会一直挥）：过了这么久、又没在说话，就回到平常站着。 */
const PASSING = new Set(["wave", "startle", "salute", "bow", "clap", "thumbs", "stomp", "jump", "throw", "offer", "stop", "cheer", "idea", "shrug", "facepalm"]);
const SETTLE = 3.2;
/** 平时看板时，这类姿势每隔一阵再来一次。 */
export function settled(pose: string | undefined, since: number, loop = false): string | undefined {
  if (!pose || !PASSING.has(pose)) return pose;
  return (loop ? since % 9 : since) < SETTLE ? pose : undefined;
}

/** 特效、动作配什么声音。 */
const FX_SOUND: Record<string, string> = { confetti: "tada", sparkle: "chime", hearts: "chime", poof: "poof", smoke: "poof", boom: "boom", impact: "hit", shine: "chime", lightning: "zap", money: "coin", notes: "chime", speed: "whoosh", fireworks: "tada", angry: "hit" };
const MOTION_SOUND: Record<string, string> = { jump: "boing", bounce: "boing", pop: "pop", spin: "whoosh", flip: "whoosh", tada: "tada", squash: "boing", recoil: "whoosh", drop: "thud", shake: "rattle", wobble: "rattle", tremble: "rattle" };
const ENTER_SOUND: Record<string, string> = { pop: "pop", drop: "thud", grow: "rise", fly: "whoosh" };
const EXIT_SOUND: Record<string, string> = { erase: "erase", poof: "poof", pop: "pop", fly: "whoosh" };

export function buildTimeline(run: readonly TraceStep[], materialize: Materialize, opts: TimelineOptions = {}): Timeline {
  const state = new Map<string, El>();
  const tracks = new Map<string, Seg[]>();
  const cues: CueSeg[] = [];
  const camera: CameraKey[] = [];
  const steps: StepInfo[] = [];
  const firstSeen: string[] = [];
  const pens: Timeline["pens"] = [];
  const sounds: SoundCue[] = [];
  const scenes: Timeline["scenes"] = [];
  const hosts: Timeline["hosts"] = [];
  const lines: { who: string | null; text: string; t0: number; t1: number; end: number }[] = [];
  /** 每个人的样子什么时候换的。 */
  const looks = new Map<string, { t: number; spec: ActorSpec }[]>();
  /** 每个人什么时候转向哪边。 */
  const turns = new Map<string, { t: number; dir: 1 | -1 }[]>();
  const turn = (id: string, at: number, dir: 1 | -1) => {
    const list = turns.get(id) ?? [];
    if (list[list.length - 1]?.dir !== dir) list.push({ t: at, dir });
    turns.set(id, list);
  };
  let scene: SceneRef | null = null;
  /** 元素是哪一场的：换场后各画各的，隔壁那场的背景铺不过来。 */
  const homes = new Map<string, string>();
  const push = (id: string, seg: Seg) => {
    let list = tracks.get(id);
    if (scene && seg.mode !== "remove" && !homes.has(id)) homes.set(id, scene.id);
    if (!list) {
      list = [];
      tracks.set(id, list);
      firstSeen.push(id);
    }
    list.push(seg);
  };
  const dress = (e: El, at: number) => {
    const spec = actorOf(e);
    if (!spec) return;
    const list = looks.get(e.id) ?? [];
    if (JSON.stringify(list[list.length - 1]?.spec) !== JSON.stringify(spec)) list.push({ t: at, spec });
    looks.set(e.id, list);
    if (spec.flip !== undefined) turn(e.id, at, spec.flip ? -1 : 1);
  };

  const v2 = run[0]?.v === 2;
  if (v2 && run[0].base) {
    const baseEls = (run[0].base.elements ?? []).filter((e) => !e.isDeleted);
    const made = materialize(run[0].base.pending ?? [], baseEls);
    for (const e of [...baseEls, ...made]) {
      state.set(e.id, e);
    }
    for (const [id, e] of state) {
      push(id, { t0: -Infinity, t1: -Infinity, mode: "cut", from: null, to: e });
      dress(e, -1e3);
    }
  }
  const initial = union([...state.values()].filter(visible).map(boxOf));
  /** 场里现在的取景。 */
  let shot: Rect | null = null;
  let t = LEAD_IN;
  run.forEach((rec, si) => {
    if (rec.scene && rec.scene.id !== scene?.id) {
      // 换场：前一场说完，转场走到一半新的一步才开始。
      const cut = rec.scene.transition === "cut";
      if (si > 0 && !cut) t += SCENE_GAP;
      scene = rec.scene;
      scenes.push({ t: si > 0 && !cut ? t - SCENE_GAP : t - LEAD_IN, scene });
      const t0 = si === 0 ? -1 : cut ? t : t - SCENE_GAP;
      camera.push({ t0, t1: si === 0 ? -0.5 : cut ? t : t + 0.2, target: { all: null, focus: null, explicit: { x: scene.x, y: scene.y, width: scene.width, height: scene.height }, padding: 0, scene } });
      if (si > 0 && !cut) sounds.push({ t: t0 + 0.05, d: 0.7, kind: "page" });
    }
    const start = t;
    const speaker = typeof rec.who === "string" && rec.who !== "host" ? rec.who : null;
    const fresh = !!rec.scene && scenes[scenes.length - 1]?.scene === rec.scene;
    const say = typeof rec.say === "string" ? rec.say.trim() : "";
    const ss = say ? sentences(say) : [];
    const heard = ss.map((text) => opts.seconds?.(text, speaker));
    const lengths = ss.map((text, i) => heard[i] ?? sentenceSeconds(text));
    const speech = lengths.reduce((n, d) => n + d, 0) + SENTENCE_GAP * Math.max(0, ss.length - 1);
    const sayTokens = tokens(say);
    const syll = (ws: readonly string[]) => ws.reduce((n, w) => n + tokenLength(w), 0);
    /** 第 idx 个词念到的时刻。有配音时先落到它那一句，再在句子里按音节分：快慢不匀不会一路累积。 */
    const phraseTime = (idx: number): number => {
      if (heard.every((d) => d === undefined)) return (speech * syll(sayTokens.slice(0, idx))) / Math.max(1, syll(sayTokens));
      let first = 0;
      let at = 0;
      for (let i = 0; i < ss.length; i++) {
        const ws = tokens(ss[i]);
        if (idx < first + ws.length) return at + (lengths[i] * syll(ws.slice(0, idx - first))) / Math.max(1, syll(ws));
        first += ws.length;
        at += lengths[i] + SENTENCE_GAP;
      }
      return speech;
    };
    let cursor = 0;
    let prevEnd = 0;
    let lastEnd = 0;
    const touched: Rect[] = [];
    /** 这一步的主角：画了谁、动了谁、指着谁。 */
    const cast = new Set<string>();
    let explicitCamera = false;
    const beats = v2 ? (rec.beats ?? []) : legacyBeats(rec, materialize, state);

    for (const beat of beats) {
      let rel = prevEnd;
      if (typeof beat.at === "string") {
        const idx = findPhrase(tokens(beat.at), sayTokens, cursor);
        if (idx >= 0) {
          cursor = idx;
          rel = phraseTime(idx);
        }
      } else if (typeof beat.at === "number") rel = beat.at;
      const t0 = start + rel;
      const given = typeof beat.duration === "number" ? beat.duration : undefined;
      let end = t0;

      // 删掉的：退场（框里的标签跟着走）。
      const setIds = new Set([...(beat.set ?? []), ...(beat.setPending ?? [])].map((e) => e.id));
      const drops = new Set(beat.drop ?? []);
      for (const id of [...drops]) if (state.has(`${id}-label`) && !setIds.has(`${id}-label`)) drops.add(`${id}-label`);
      const gone = new Set<string>();
      for (const id of drops) {
        const prev = state.get(id);
        if (!prev) continue;
        // 删了又在同一拍里重建（箭头退回骨架重连）：不是删除，是变化。
        if (setIds.has(id)) continue;
        const how = beat.exit ?? "erase";
        touched.push(boxOf(prev));
        state.delete(id);
        if (how === "walk" && actorOf(prev)) {
          // 走出画面：往近的那一边。
          const b = boxOf(prev);
          const field = scene ?? { x: b.x - 500, y: b.y, width: b.width + 1000, height: 0 };
          const left = b.x + b.width / 2 < field.x + field.width / 2;
          const to = left ? field.x - b.width : field.x + field.width + b.width;
          const path = [center(b), { x: to + b.width / 2, y: center(b).y }];
          const d = given ?? clamp(polylineLength(path) / WALK_SPEED, 0.5, 2.6);
          push(id, { t0, t1: t0 + d, mode: "along", from: prev, to: null, path, how: "walk" });
          turn(id, t0, left ? -1 : 1);
          sounds.push({ t: t0, d, kind: "steps" });
          end = Math.max(end, t0 + d);
          continue;
        }
        const d = given ?? EXIT[how] ?? FADE;
        push(id, { t0, t1: t0 + d, mode: "remove", from: prev, to: null, how: how === "walk" ? "fade" : how });
        if (!parentOf(prev)) gone.add(how);
        end = Math.max(end, t0 + d);
      }
      for (const how of gone) if (EXIT_SOUND[how]) sounds.push({ t: t0, d: given ?? EXIT[how] ?? FADE, kind: EXIT_SOUND[how] });

      // 新的、变了的。
      const incoming: El[] = [...((beat.set ?? []) as El[])];
      if (beat.setPending?.length) {
        const existing = [...state.values()].filter((e) => !drops.has(e.id));
        incoming.push(...materialize(beat.setPending, [...existing, ...incoming]));
      }
      const entries: El[] = [];
      const changes: [El, El][] = [];
      for (const e of incoming) {
        if (e.isDeleted) continue;
        const prev = state.get(e.id);
        cast.add(parentOf(e) ?? e.id);
        if (!prev) entries.push(e);
        else if (!same(prev, e)) changes.push([prev, e]);
        state.set(e.id, e);
      }

      // 登场：一笔笔画，一个接一个；图章的部件按先后画，标签在框画完后写。
      const enter = beat.enter ?? "draw";
      // 背景先铺上，不占笔、不占时间。
      // 刚换场：转场一开始新的一场就是铺好的。
      for (const e of entries.filter(backdropOf)) push(e.id, fresh && t0 - start < 0.5 ? { t0: start - LEAD_IN - SCENE_GAP, t1: start - LEAD_IN - SCENE_GAP, mode: "cut", from: null, to: e } : { t0, t1: t0 + 0.35, mode: "enter", how: "fade", from: null, to: e });
      const drawn = entries.filter((e) => !backdropOf(e));
      entries.splice(0, entries.length, ...drawn);
      const entryIds = new Set(entries.map((e) => e.id));
      const tops = entries.filter((e) => !parentOf(e) || !entryIds.has(parentOf(e)!));
      const kids = new Map<string, El[]>();
      for (const e of entries) {
        const p = parentOf(e);
        if (p && entryIds.has(p)) kids.set(p, [...(kids.get(p) ?? []), e]);
      }
      if (enter === "none") {
        for (const e of entries) push(e.id, { t0, t1: t0, mode: "cut", from: null, to: e });
        for (const e of entries) dress(e, t0);
      } else if (enter !== "draw") {
        // 整个蹦出来 / 落下来 / 走进来：几个东西错开一点点。
        tops.forEach((e, i) => {
          const at = t0 + i * (given === 0 ? 0 : 0.12);
          const walks = enter === "walk" && !!actorOf(e);
          let d = given ?? ENTER[enter] ?? 0.5;
          if (walks) {
            const b = boxOf(e);
            const field = scene ?? { x: b.x - 420, y: b.y, width: b.width + 840, height: 0 };
            const left = b.x + b.width / 2 < field.x + field.width / 2;
            const from = left ? field.x - b.width : field.x + field.width + b.width;
            const path = [{ x: from + b.width / 2, y: center(b).y }, center(b)];
            d = given ?? clamp(polylineLength(path) / WALK_SPEED, 0.6, 2.8);
            push(e.id, { t0: at, t1: at + d, mode: "along", from: null, to: e, path, how: "walk" });
            dress(e, at);
            turn(e.id, at, left ? 1 : -1);
            sounds.push({ t: at, d, kind: "steps" });
          } else {
            const how = enter === "walk" ? "fade" : enter;
            push(e.id, { t0: at, t1: at + d, mode: "enter", how, from: null, to: e });
            dress(e, at + d * 0.5);
            if (ENTER_SOUND[how]) sounds.push({ t: how === "drop" ? at + d * 0.42 : at, d, kind: ENTER_SOUND[how] });
          }
          for (const k of kids.get(e.id) ?? []) push(k.id, { t0: at, t1: at + d, mode: "enter", how: walks ? "fade" : enter === "walk" ? "fade" : enter, from: null, to: k });
          end = Math.max(end, at + d);
        });
      } else {
        const plan = tops.map((e) => {
          const own = kids.get(e.id) ?? [];
          const parts = own.filter((k) => !(typeof k.containerId === "string" && k.containerId === e.id));
          const labels = own.filter((k) => typeof k.containerId === "string" && k.containerId === e.id);
          const inks = parts.map(drawSeconds);
          const sum = inks.reduce((n, d) => n + d, 0);
          // 人的名字、标题的下划线和小字：主体画完再接着写；坐标轴的刻度这类和主体一起出。
          const after = parts.length > 0 && !e.customData?.dockStamp && (!!actorOf(e) || !!propOf(e) || e.type === "text");
          const body = parts.length && e.customData?.dockStamp ? clamp(sum * 0.35, 0.6, 1.8) : after ? drawSeconds(e) + sum * 0.8 : Math.max(drawSeconds(e), ...inks);
          const typing = labels.reduce((n, l) => Math.max(n, drawSeconds(l)), 0);
          return { e, parts, inks, labels, body, typing, main: after ? drawSeconds(e) / body : 1 };
        });
        const total = plan.reduce((n, p) => n + p.body + p.typing, 0);
        const scale = given !== undefined ? (total > 0 ? given / total : 0) : total > MAX_DRAW_BEAT ? MAX_DRAW_BEAT / total : 1;
        const hop = given !== undefined || scale < 1 ? 0 : HOP;
        const draw = (e: El, a: number, b: number) => {
          push(e.id, { t0: a, t1: b, mode: "enter", how: "draw", from: null, to: e });
          if (b > a) pens.push({ t0: a, t1: b, el: e });
        };
        let c = t0;
        plan.forEach((p, i) => {
          if (i > 0) c += hop;
          const tb = c + p.body * scale;
          const stamp = !!p.e.customData?.dockStamp && p.parts.length > 0;
          if (stamp) push(p.e.id, { t0: c, t1: c, mode: "cut", from: null, to: p.e });
          else draw(p.e, c, c + (tb - c) * p.main);
          dress(p.e, c + (tb - c) * p.main);
          // 图章：部件按画的先后一笔接一笔；没有主体的（坐标轴的刻度等）一起出。
          const sum = p.inks.reduce((n, d) => n + d, 0) || 1;
          const inTurn = stamp || p.main < 1;
          let q = stamp ? c : c + (tb - c) * p.main;
          const room = tb - q;
          p.parts.forEach((part, j) => {
            const len = inTurn ? (room * p.inks[j]) / sum : tb - c;
            draw(part, inTurn ? q : c, inTurn ? q + len : tb);
            q += len;
          });
          const tl = tb + p.typing * scale;
          for (const l of p.labels) draw(l, tb, tl);
          sounds.push({ t: c, d: tl - c, kind: "pencil" });
          c = tl;
        });
        end = Math.max(end, c);
      }
      for (const e of entries) touched.push(boxOf(e));

      // 变化：补间；move 的那个沿路径走；人换姿势不用补间几何，过渡在 looks 里。
      const moving = beat.op === "move" && typeof beat.target === "string" ? beat.target : null;
      const path = beat.path?.map(([x, y]) => ({ x, y }));
      for (const [prev, next] of changes) {
        const keys = changedKeys(prev, next);
        const actor = actorOf(next);
        const quiet = keys.every((k) => QUIET.has(k) || (FIGURE_FILE.has(k) && !!actor)) && !propOf(next);
        const along = !!(moving && next.id === moving && path && path.length >= 2);
        const len = along ? polylineLength(path!) : 0;
        const how = along ? (beat.how ?? (actor ? "walk" : "slide")) : undefined;
        const byLength = how === "walk" || how === "sneak" ? clamp(len / WALK_SPEED, 0.5, 3.2) : how === "run" ? clamp(len / RUN_SPEED, 0.45, 2.2) : how === "jump" ? clamp(len / 520, 0.6, 1.4) : ALONG;
        const seg: Seg = along
          ? { t0, t1: t0 + (given ?? byLength), mode: "along", from: prev, to: next, path, how }
          : { t0, t1: quiet ? t0 : t0 + (given ?? UPDATE), mode: given === 0 || quiet ? "cut" : "tween", from: prev, to: next };
        if (along && actor) {
          const dx = path![path!.length - 1].x - path![0].x;
          if (Math.abs(dx) > 12 && actor.flip === undefined) turn(next.id, t0, dx > 0 ? 1 : -1);
          sounds.push({ t: t0, d: seg.t1 - t0, kind: how === "jump" ? "boing" : how === "fly" || how === "slide" ? "whoosh" : "steps" });
        } else if (along) sounds.push({ t: t0, d: seg.t1 - t0, kind: "whoosh" });
        // 这个元素还有一段没演完（比如正沿路径走，又被连上一条箭头 / 改了颜色）：叠上去，
        // 只接管变了的属性，别从终态重新起步把那段演到一半的动画截断。
        const list = tracks.get(next.id) ?? [];
        let last: Seg | null = null;
        for (const x of list) if (x.t0 <= t0 && (!last || x.t0 >= last.t0)) last = x;
        if (last && last.t1 > t0 && last.to && last.mode !== "cut" && last.mode !== "remove") {
          seg.from = sample(last, t0) ?? prev;
          seg.under = last;
          seg.keys = keys;
          seg.front = seg.t1;
          seg.t1 = Math.max(seg.t1, last.t1);
        }
        push(next.id, seg);
        dress(next, t0);
        if (!quiet || along) {
          end = Math.max(end, seg.front ?? seg.t1);
          touched.push(boxOf(prev), boxOf(next));
        } else if (actor) end = Math.max(end, t0 + Math.min(given ?? 0.5, 30));
      }

      // 导演提示。
      if (beat.cue) {
        const cue = beat.cue;
        for (const id of [cue.id, ...(cue.ids ?? []), cue.from, cue.to]) if (id) cast.add(id);
        if (cue.path) touched.push(...cue.path.map(([x, y]) => ({ x: x - 40, y: y - 40, width: 80, height: 80 })));
        const t1 = t0 + (given ?? cueSeconds(cue, state));
        if (cue.kind === "camera" || cue.kind === "focus") {
          explicitCamera = true;
          const ids = cue.kind === "focus" ? (cue.ids ?? []) : Array.isArray(cue.fit) ? cue.fit : null;
          let rect: Rect | null = null;
          let padding = cue.padding ?? 60;
          if (cue.rect) {
            rect = { x: cue.rect.x, y: cue.rect.y, width: cue.rect.width, height: cue.rect.height ?? 0 };
          } else if (ids) {
            rect = union(ids.map((id) => state.get(id)).filter((e): e is El => !!e).map(boxOf));
          } else if (scene) {
            // 一场里的 "all" 就是这一场，不是整块板。
            rect = { x: scene.x, y: scene.y, width: scene.width, height: scene.height };
            padding = 0;
          } else {
            rect = union([...state.values()].filter(visible).map(boxOf));
          }
          if (rect) camera.push({ t0, t1, target: { all: null, focus: null, explicit: rect, padding } });
        } else {
          cues.push({ t0, t1, cue });
          const kind = cue.kind === "fx" ? FX_SOUND[cue.fx ?? ""] : cue.kind === "motion" ? MOTION_SOUND[cue.motion ?? ""] : cue.kind === "send" ? (cue.as || cue.arc ? "whoosh" : "send") : cue.kind === "bubble" ? "pop" : cue.kind === "pulse" ? "pop" : "";
          if (kind) sounds.push({ t: t0, d: t1 - t0, kind });
        }
        // 气泡挂着就行，不用等它收了才接下一个动作。
        end = Math.max(end, cue.kind === "bubble" ? Math.min(t1, t0 + 0.5) : t1);
      }

      prevEnd = end - start;
      lastEnd = Math.max(lastEnd, prevEnd);
    }

    const length = Math.max(speech, lastEnd, num(rec.duration)) + num(rec.pause);
    const stepEnd = start + Math.max(length, 0.6);
    if (!explicitCamera && scene) {
      // 场里没指定镜头：自己运镜。换场第一步给全景，之后谁有戏推近谁；整场都有戏就退回全景。
      const shown = [...state.values()].filter((e) => visible(e) && !backdropOf(e) && hits(boxOf(e), scene!));
      shot = frameIn(scene, fresh ? [] : [...touched, ...shown.filter((e) => cast.has(e.id) || e.id === speaker).map(bodyOf)], shown.map(bodyOf), speaker ? shown.filter((e) => e.id === speaker).map(bodyOf)[0] : undefined, fresh ? null : shot);
      camera.push({ t0: start, t1: start + CAMERA * 1.3, target: { all: null, focus: null, explicit: shot, padding: 0 } });
    } else if (!explicitCamera && touched.length) {
      const all = union([...state.values()].filter(visible).map(boxOf));
      camera.push({ t0: start, t1: start + CAMERA, target: { all, focus: union(touched), explicit: null, padding: 60 } });
    }
    // 字幕：一句一句，按音节比例分时间。
    const who = speaker;
    let st = start;
    const sentInfo = ss.map((text, i) => {
      const d = lengths[i];
      const info = { text, t0: st, t1: st + d + SENTENCE_GAP };
      lines.push({ who, text, t0: st, t1: st + d, end: st + d + SENTENCE_GAP });
      st += d + SENTENCE_GAP;
      return info;
    });
    if (sentInfo.length) sentInfo[sentInfo.length - 1].t1 = Math.max(sentInfo[sentInfo.length - 1].t1, stepEnd);
    steps.push({ say, start, end: stepEnd, sentences: sentInfo });
    hosts.push({ t0: start, t1: stepEnd, host: rec.host, who });
    // 说话的人转向听的人：板上还有别人时面对面，只有一个人时朝画面中间。
    const people = [...state.values()].filter((e) => actorOf(e) && visible(e) && (!scene || hits(boxOf(e), scene)));
    for (const e of people) {
      if (actorOf(e)!.flip !== undefined || (turns.get(e.id)?.length && turns.get(e.id)![turns.get(e.id)!.length - 1].t >= start)) continue;
      const me = center(boxOf(e)).x;
      const other = who && who !== e.id ? people.find((p) => p.id === who) : [...people].filter((p) => p.id !== e.id).sort((a, b) => Math.abs(center(boxOf(a)).x - me) - Math.abs(center(boxOf(b)).x - me))[0];
      const to = other ? center(boxOf(other)).x : scene ? scene.x + scene.width / 2 : me + 1;
      if (Math.abs(to - me) > 20) turn(e.id, Math.max(start, looks.get(e.id)?.[0]?.t ?? start), to > me ? 1 : -1);
    }
    t = stepEnd + (si < run.length - 1 ? STEP_GAP : 0);
  });
  const duration = t + TAIL;
  camera.sort((a, b) => a.t0 - b.t0);
  pens.sort((a, b) => a.t0 - b.t0);
  sounds.sort((a, b) => a.t - b.t);

  // 图层顺序：施工后的顺序为准；标签跟着它的框，删掉的按第一次出现的先后。
  const order = new Map<string, number>();
  (run[0]?.order ?? []).forEach((id, i) => order.set(id, i));
  firstSeen.forEach((id, i) => {
    if (!order.has(id)) order.set(id, 1e6 + i);
  });
  const keyOf = (e: El): number => {
    const own = order.get(e.id);
    if (typeof e.containerId === "string" && e.containerId) return (order.get(e.containerId) ?? own ?? 0) + 0.5;
    return own ?? 2e6;
  };

  const at = <T extends { t: number }>(list: readonly T[] | undefined, time: number): number => {
    let k = -1;
    for (let i = 0; list && i < list.length && list[i].t <= time; i++) k = i;
    return k;
  };
  const facing = (id: string, time: number): number => {
    const list = turns.get(id);
    const k = at(list, time);
    if (!list || k < 0) return 1;
    const from = k > 0 ? list[k - 1].dir : list[k].dir;
    return lerp(from, list[k].dir, minJerk(progress(time, list[k].t, list[k].t + TURN)));
  };
  const speakingAt = (time: number): Speaking | null => {
    const i = lines.findIndex((l) => time >= l.t0 && time < l.end);
    if (i < 0) return null;
    const l = lines[i];
    const into = time - l.t0;
    const level = time >= l.t1 ? 0 : (opts.level?.(l.text, into, l.who) ?? chatter(time) * Math.min(1, (l.t1 - time) * 6, into * 8 + 0.3));
    return { who: l.who, text: unspell(l.text), line: i, t0: l.t0, t1: l.t1, level };
  };

  const frameAt = (time: number): Frame => {
    const out = new Map<string, El>();
    const live = new Map<string, Live>();
    const finals = new Map<string, El | null>();
    const speaking = speakingAt(time);
    for (const [id, segs] of tracks) {
      let seg: Seg | null = null;
      for (const s of segs) if (s.t0 <= time && (!seg || s.t0 >= seg.t0)) seg = s;
      if (!seg) continue;
      let e = sample(seg, time);
      // 走出画面的：还没走完时照画。
      if (!e && seg.mode === "along" && time < seg.t1 && seg.from) {
        const p = pointAt(seg.path ?? [], strideEase(progress(time, seg.t0, seg.t1), seg.how));
        e = { ...seg.from, x: p.x - num(seg.from.width) / 2, y: p.y - num(seg.from.height) / 2 };
      }
      if (seg.mode === "remove" && time >= seg.t1) e = null;
      finals.set(id, seg.to);
      if (!e || e.isDeleted) continue;
      out.set(id, e);
      const l = phaseOf(seg, time);
      if (looks.has(id)) l.actor = actorLive(id, e, seg, time, speaking);
      if (l.draw !== undefined || l.enter || l.exit || l.actor) live.set(id, l);
    }
    // 子元素（框里的标签、图章 / 坐标轴的部件）跟着父元素走。
    for (const [id, e] of out) {
      const pid = parentOf(e);
      if (!pid) continue;
      const parent = out.get(pid);
      const pFinal = finals.get(pid);
      const mine = finals.get(id);
      if (!parent || !pFinal || !mine) continue;
      const dx = num(parent.x) - num(pFinal.x);
      const dy = num(parent.y) - num(pFinal.y);
      if (Math.abs(dx) > 0.01 || Math.abs(dy) > 0.01) out.set(id, { ...e, x: num(mine.x) + dx, y: num(mine.y) + dy });
    }
    const active: ActiveCue[] = [];
    for (const c of cues) {
      if (time < c.t0 || time > c.t1) continue;
      const p = progress(time, c.t0, c.t1);
      const a: ActiveCue = { cue: c.cue, p, t: time - c.t0 };
      const ids = c.cue.ids ?? (c.cue.id ? [c.cue.id] : []);
      if (c.cue.kind === "send") {
        const paths: Pt[][] = [];
        for (const id of c.cue.arrows ?? []) {
          const e = out.get(id) ?? finals.get(id);
          const pts = e && absPoints(e);
          if (pts) paths.push(c.cue.reverse ? [...pts].reverse() : pts);
        }
        if (c.cue.path) {
          const pts = c.cue.path.map(([x, y]) => ({ x, y }));
          paths.push(c.cue.reverse ? pts.reverse() : pts);
        }
        if (!paths.length && c.cue.from && c.cue.to) {
          const a1 = out.get(c.cue.from);
          const b1 = out.get(c.cue.to);
          if (a1 && b1) paths.push([center(boxOf(a1)), center(boxOf(b1))]);
        }
        a.paths = paths;
      } else if (c.cue.kind === "motion") {
        for (const id of ids) {
          if (!out.has(id)) continue;
          const l = live.get(id) ?? {};
          l.motions = [...(l.motions ?? []), { kind: c.cue.motion ?? "pop", u: p, t: time - c.t0 }];
          live.set(id, l);
        }
      } else if (c.cue.kind === "pulse") {
        // 鼓一下再落回去。
        for (const id of ids) {
          if (!out.has(id)) continue;
          const l = live.get(id) ?? {};
          l.motions = [...(l.motions ?? []), { kind: "pulse", u: p, t: time - c.t0 }];
          live.set(id, l);
        }
      } else {
        const e = c.cue.id ? out.get(c.cue.id) : undefined;
        a.target = e ? center(boxOf(e)) : typeof c.cue.x === "number" && typeof c.cue.y === "number" ? { x: c.cue.x, y: c.cue.y } : undefined;
      }
      active.push(a);
    }
    const elements = [...out.values()].sort((a, b) => keyOf(a) - keyOf(b));
    const step = stepAtTime(steps, time);
    const said = steps[step]?.sentences.find((s) => time >= s.t0 && time < s.t1);
    const caption = said ? pieceAt(unspell(said.text), (time - said.t0) / Math.max(0.1, said.t1 - said.t0)) : null;
    return { elements, live, speaking, caption, step, cues: active };
  };

  const actorLive = (id: string, e: El, seg: Seg, time: number, speaking: Speaking | null): ActorLive => {
    const list = looks.get(id)!;
    const k = Math.max(0, at(list, time));
    let walk: ActorLive["walk"] = null;
    for (let s: Seg | undefined = seg; s; s = s.under) {
      if (s.mode !== "along" || time >= s.t1 || !s.path) continue;
      const how = s.how ?? "walk";
      const u = progress(time, s.t0, s.t1);
      const len = polylineLength(s.path);
      const size = Math.max(0.2, num(e.height) / 220);
      walk = { how, phase: ((len * strideEase(u, how)) / (STRIDE * size * (how === "run" ? 1.5 : 1))) * Math.PI * 2, amount: Math.min(1, u * 8, (1 - u) * 8) };
      break;
    }
    const talking = speaking?.who === id;
    return { since: time - list[k].t, from: k > 0 ? list[k - 1].spec : null, walk, talk: talking ? speaking!.level : 0, line: talking ? speaking!.line : null, dir: facing(id, time) };
  };

  // 施工前就在板上的：站在哪一场的地盘里就算哪一场的。
  const homeOf = (id: string): string | null => {
    const own = homes.get(id);
    if (own) return own;
    const e = tracks.get(id)?.find((x) => x.to)?.to;
    if (!e) return null;
    const c = center(boxOf(e));
    const home = scenes.find(({ scene: r }) => c.x >= r.x && c.x <= r.x + r.width && c.y >= r.y && c.y <= r.y + r.height)?.scene.id ?? null;
    if (home) homes.set(id, home);
    return home;
  };

  const stock = new Map<string, Set<string>>();
  for (const [id, list] of tracks) for (const s of list) {
    const kind = s.to ? propOf(s.to)?.kind : undefined;
    const home = kind ? homeOf(id) : null;
    if (kind && home) stock.set(home, (stock.get(home) ?? new Set()).add(kind));
  }
  const none: ReadonlySet<string> = new Set();
  const placed = (id: string) => stock.get(id) ?? none;

  return { duration, steps, camera, initial, pens, sounds, scenes, hosts, homeOf, placed, frameAt };
}

/** 人的身子（不算四周留的空）。 */
function bodyOf(e: El): Rect {
  const b = boxOf(e);
  return actorOf(e) ? { x: b.x + b.width * 0.19, y: b.y + b.height * 0.08, width: b.width * 0.62, height: b.height * 0.92 } : b;
}

/** 最多推近到几倍；不到这么多就别动。 */
const PUSH: [number, number] = [1.14, 1.5];
/**
 * 一场里怎么取景：框住有戏的（`focus`），四周留白，不把谁切掉一半；和场同比例、不出场。
 * 说话的人头上要给气泡留地方。和现在的取景差不多就不动（`now`）。
 */
export function frameIn(scene: Rect, focus: readonly Rect[], others: readonly Rect[], speaker: Rect | undefined, now: Rect | null): Rect {
  const full = { x: scene.x, y: scene.y, width: scene.width, height: scene.height };
  const own = focus.filter((r) => hits(r, scene));
  let r = union(speaker ? [...own, { x: speaker.x - 170, y: speaker.y - 190, width: speaker.width + 340, height: speaker.height + 190 }] : own);
  if (!r) return now ?? full;
  const pad = 64;
  r = { x: r.x - pad, y: r.y - pad, width: r.width + pad * 2, height: r.height + pad * 2 };
  const ratio = scene.width / scene.height;
  const shape = (q: Rect): Rect => {
    const w = clamp(Math.max(q.width, q.height * ratio), scene.width / PUSH[1], scene.width);
    const h = w / ratio;
    return { x: clamp(q.x + q.width / 2 - w / 2, scene.x, scene.x + scene.width - w), y: clamp(q.y + q.height / 2 - h / 2, scene.y, scene.y + scene.height - h), width: w, height: h };
  };
  let out = shape(r);
  for (let i = 0; i < 6; i++) {
    const cut = others.filter((o) => hits(o, out) && !inside(o, out));
    if (!cut.length) break;
    out = shape(union([r, ...cut.map((o) => ({ x: o.x - 24, y: o.y - 24, width: o.width + 48, height: o.height + 48 }))])!);
    r = out;
  }
  if (scene.width / out.width < PUSH[0]) return full;
  if (now && now.width < scene.width && inside(own.length ? union(own)! : out, now) && Math.abs(now.width / out.width - 1) < 0.25) return now;
  return out;
}

const hits = (a: Rect, b: Rect) => a.x < b.x + b.width && a.x + a.width > b.x && a.y < b.y + b.height && a.y + a.height > b.y;
const stepAtTime = (steps: readonly StepInfo[], t: number): number => {
  let step = -1;
  steps.forEach((s, i) => {
    if (t >= s.start) step = i;
  });
  return step;
};

// ---- 镜头：时间轴的目标 → 某个视口大小下的位置 ----

export interface Cam {
  cx: number;
  cy: number;
  zoom: number;
}

export interface Viewport {
  width: number;
  height: number;
  /** 上下左右被工具条 / 字幕挡住的屏幕像素。 */
  pad?: { top: number; right: number; bottom: number; left: number };
}

/** 低于这个缩放字看不清：整板放不下时只框这一步画的东西。 */
const READABLE = 0.55;

function fitCam(r: Rect, view: Viewport, padding: number, maxZoom: number): Cam {
  const pad = view.pad ?? { top: 0, right: 0, bottom: 0, left: 0 };
  const vw = Math.max(50, view.width - pad.left - pad.right);
  const vh = Math.max(50, view.height - pad.top - pad.bottom);
  const w = Math.max(r.width, 40) + padding * 2;
  const h = Math.max(r.height, 40) + padding * 2;
  const zoom = clamp(Math.min(vw / w, vh / h), 0.1, maxZoom);
  // 视口中心（扣掉遮挡后）对准框的中心。
  const c = center(r);
  const offX = (pad.left - pad.right) / 2 / zoom;
  const offY = (pad.top - pad.bottom) / 2 / zoom;
  return { cx: c.x - offX, cy: c.y - offY, zoom };
}

function camRect(cam: Cam, view: Viewport): Rect {
  const w = view.width / cam.zoom;
  const h = view.height / cam.zoom;
  return { x: cam.cx - w / 2, y: cam.cy - h / 2, width: w, height: h };
}

const inside = (a: Rect, b: Rect) => a.x >= b.x && a.y >= b.y && a.x + a.width <= b.x + b.width && a.y + a.height <= b.y + b.height;

export interface CamSeg {
  t0: number;
  t1: number;
  from: Cam;
  to: Cam;
  /** 换场怎么换（没有 = 镜头移过去）。 */
  how?: string;
  /** 停着的时候慢慢往里推（有场的讲解）；这一段开始时已经推了多少。 */
  creep?: number;
}

/** 镜头停着时慢慢往里推一点点：画面不会僵在那里。 */
const creepAt = (s: number) => 0.045 * (1 - Math.exp(-Math.max(0, s) / 7));
const closer = (c: Cam, k: number): Cam => (k ? { ...c, zoom: c.zoom * (1 + k) } : c);

/** 按视口把镜头关键帧解成一段段移动（默认镜头：已经看得见就不动；整板放不下就只框这一步）。 */
export function resolveCamera(tl: Timeline, view: Viewport, start?: Cam): CamSeg[] {
  const first = tl.initial ?? tl.camera.find((k) => k.target.all || k.target.explicit)?.target.all ?? null;
  // 画面大（1080p 的成片）就能推得更近：小小一张图不缩在正中间。
  const near = Math.max(1, Math.min(view.width, (view.height * 16) / 9) / 1200);
  let cam: Cam = start ?? (first ? fitCam(first, view, 60, near) : { cx: 0, cy: 0, zoom: 1 });
  const out: CamSeg[] = [{ t0: -Infinity, t1: -Infinity, from: cam, to: cam }];
  for (const k of tl.camera) {
    let next: Cam | null = null;
    if (k.target.explicit) {
      const r = k.target.explicit;
      const rect = r.height > 0 ? r : { ...r, height: (r.width * view.height) / view.width };
      next = fitCam(rect, view, k.target.padding, 2 * near);
    } else {
      const shown = camRect(cam, view);
      const pad = view.pad ?? { top: 0, right: 0, bottom: 0, left: 0 };
      const safe = { x: shown.x + pad.left / cam.zoom, y: shown.y + pad.top / cam.zoom, width: shown.width - (pad.left + pad.right) / cam.zoom, height: shown.height - (pad.top + pad.bottom) / cam.zoom };
      if (k.target.focus && inside(k.target.focus, safe) && cam.zoom >= READABLE * near) continue;
      const all = k.target.all ? fitCam(k.target.all, view, k.target.padding, near) : null;
      next = all && all.zoom >= READABLE * near ? all : k.target.focus ? fitCam(k.target.focus, view, k.target.padding, near) : all;
    }
    if (!next) continue;
    if (Math.abs(next.zoom / cam.zoom - 1) < 0.004 && Math.hypot(next.cx - cam.cx, next.cy - cam.cy) * cam.zoom < 2) continue;
    if (k.target.scene) {
      // 换场：转场走完就到位，不看路程。
      out.push({ t0: k.t0, t1: k.t1, from: cam, to: next, how: k.target.scene.transition ?? "page" });
      cam = next;
      continue;
    }
    // 远距离换场景：多给点时间（cameraAt 里还会先拉远再推近）。
    const travel = Math.hypot(next.cx - cam.cx, next.cy - cam.cy) * Math.min(cam.zoom, next.zoom);
    const t1 = k.t1 + Math.min(1.2, Math.max(0, travel - view.width) / 3000);
    out.push({ t0: k.t0, t1, from: cam, to: next });
    cam = next;
  }
  if (tl.scenes.length) out.forEach((s, i) => (s.creep = i && Number.isFinite(out[i - 1].t1) ? creepAt(s.t0 - out[i - 1].t1) : 0));
  return out;
}

export function cameraAt(segs: readonly CamSeg[], t: number): Cam {
  let seg = segs[0];
  for (const s of segs) if (s.t0 <= t) seg = s;
  if (!seg) return { cx: 0, cy: 0, zoom: 1 };
  const creep = seg.creep;
  if (t >= seg.t1) return creep === undefined || !Number.isFinite(seg.t1) ? seg.to : closer(seg.to, creepAt(t - seg.t1));
  if (seg.how) return progress(t, seg.t0, seg.t1) < 0.5 ? closer(seg.from, creep ?? 0) : seg.to;
  const u = minJerk(progress(t, seg.t0, seg.t1));
  // 缩放按对数插值，镜头推拉更匀；离得远（屏幕上要划过好几屏）时中途拉远一些再推近，不是一下甩过去。
  let zoom = Math.exp(lerp(Math.log(seg.from.zoom), Math.log(seg.to.zoom), u));
  const travel = Math.hypot(seg.to.cx - seg.from.cx, seg.to.cy - seg.from.cy) * Math.min(seg.from.zoom, seg.to.zoom);
  if (creep) zoom *= 1 + creep * (1 - u);
  if (travel > 1500) zoom *= 1 - clamp((travel - 1500) / (travel + 1500), 0, 0.7) * Math.sin(Math.PI * u);
  return { cx: lerp(seg.from.cx, seg.to.cx, u), cy: lerp(seg.from.cy, seg.to.cy, u), zoom };
}

/** 正在换场：从哪个镜头换到哪个、换到几成（两边的画面要叠着画）。 */
export function transitionAt(segs: readonly CamSeg[], t: number): { how: string; u: number; from: Cam; to: Cam } | null {
  let seg = segs[0];
  for (const s of segs) if (s.t0 <= t) seg = s;
  return seg?.how && t < seg.t1 && seg.t1 > seg.t0 ? { how: seg.how, u: progress(t, seg.t0, seg.t1), from: closer(seg.from, seg.creep ?? 0), to: seg.to } : null;
}

/** Excalidraw 的 appState：`屏幕 = (场景 + scroll) × zoom`。 */
export function camToAppState(cam: Cam, view: Viewport): { scrollX: number; scrollY: number; zoom: { value: number } } {
  return {
    scrollX: view.width / (2 * cam.zoom) - cam.cx,
    scrollY: view.height / (2 * cam.zoom) - cam.cy,
    zoom: { value: cam.zoom },
  };
}

export const stepAt = (tl: Timeline, t: number): number => stepAtTime(tl.steps, t);

export const latestRun = (trace: readonly TraceStep[] | undefined): TraceStep[] => {
  if (!trace || trace.length === 0) return [];
  const last = trace[trace.length - 1]?.runId;
  return last ? trace.filter((s) => s.runId === last) : [];
};

export const freshRun = (trace: readonly TraceStep[] | undefined, rev: number): TraceStep[] | null => {
  const run = latestRun(trace);
  return run.length && run[run.length - 1].targetRev === rev ? run : null;
};
