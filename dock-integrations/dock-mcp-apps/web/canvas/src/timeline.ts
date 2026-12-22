// 施工回放的时间轴：服务器的回放记录（scene.trace，见 src/canvas/steps.rs）→ 任意时刻的画面。
//
// - 每个元素一条轨道（若干段：画进来 / 淡入 / 补间 / 沿路径走 / 淡出），某一时刻的画面 = 每条轨道在那一刻的样子，
//   所以能随意拖进度、倍速、逐帧导出视频；
// - 时间按配音的真实长度排（opts.seconds），没有配音就按字幕估算朗读时长：`at` 是 say 里的一个词，念到它时动作开始；
// - 镜头：每步默认框住这一步画的东西（已经看得见就不动），`camera` / `focus` 提示指定看哪；
// - 纯函数：不碰 Excalidraw（骨架画成完整元素由调用方注入 `materialize`），Node 自带 test 直接跑。
//
// 动画手法参考 Drawcast 的 src/player/compile.ts（MIT，Copyright (c) 2026 Jude Gao）。

import { clamp, dragEase, lerp, lerpColor, minJerk, partialPolyline, pointAt, polylineLength, progress, type Pt } from "./motion.ts";
import { plotPoints, type PlotMeta } from "./plotfn.ts";

/* eslint-disable @typescript-eslint/no-explicit-any */
type Rec = Record<string, any>;
export type El = Rec & { id: string; type: string };

export interface Cue {
  kind: "focus" | "camera" | "pulse" | "point" | "send";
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
  enter?: "draw" | "fade" | "none";
  set?: El[];
  setPending?: Rec[];
  drop?: string[];
  cue?: Cue;
  path?: number[][];
  target?: string;
}

export interface TraceStep {
  v?: number;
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
}

export interface CameraKey {
  t0: number;
  t1: number;
  target: CameraTarget;
}

export interface Frame {
  elements: El[];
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
  frameAt(t: number): Frame;
}

// ---- 时间常数（秒）----

const LEAD_IN = 0.5;
const STEP_GAP = 0.35;
const TAIL = 1.0;
const FADE = 0.4;
const UPDATE = 0.5;
const ALONG = 1.2;
const CAMERA = 0.8;
const PULSE = 0.7;
const POINT = 1.1;
const SEND_SPEED = 700;
const SEND_TIME: [number, number] = [0.45, 1.6];
const SECONDS_PER_CHAR = 0.04;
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
export function sentences(say: string): string[] {
  const parts = say.match(/[^.!?。！？…\n]+[.!?。！？…]*["'”’）)]*/g) ?? [say];
  const out = parts.map((p) => p.trim()).filter((p) => tokens(p).length > 0);
  // 太短的（"Yes." "Dr."）并到前一句。
  const merged: string[] = [];
  for (const p of out) {
    if (merged.length && syllables(p) < 3) merged[merged.length - 1] += (isCjk(p[0]) ? "" : " ") + p;
    else merged.push(p);
  }
  return merged.length ? merged : [say];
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

type Mode = "cut" | "draw" | "fade" | "tween" | "along" | "remove";

interface Seg {
  t0: number;
  t1: number;
  mode: Mode;
  from: El | null;
  to: El | null;
  path?: Pt[];
  /** 叠在还没演完的上一段上：只接管 `keys` 这几个属性（到 `front` 演完），其余照下面那段走。 */
  under?: Seg;
  keys?: string[];
  front?: number;
}

/** 不影响画面的字段：只改它们的变化（比如箭头连上来，boundElements 多一项）不用演。 */
const QUIET = new Set(["version", "versionNonce", "updated", "seed", "boundElements", "index", "customData", "link", "locked", "frameId"]);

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
  if (e.type === "text") return clamp([...String(e.originalText ?? e.text ?? "")].length * SECONDS_PER_CHAR, 0.25, 2.4);
  if (e.type === "image") return FADE;
  const pts = absPoints(e);
  if (pts) {
    const len = polylineLength(pts);
    return e.type === "freedraw" ? clamp(len / 600, 0.4, 2.2) : clamp(0.3 + len / 1100, 0.35, 1.4);
  }
  return clamp(0.3 + Math.hypot(num(e.width), num(e.height)) / 1400, 0.4, 0.9);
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

/** 画到一半的样子。 */
function drawing(e: El, u: number): El {
  if (e.type === "text") {
    const text = String(e.text ?? "");
    const orig = String(e.originalText ?? text);
    const k = Math.floor(clamp(u, 0, 1) * [...text].length);
    const ko = Math.floor(clamp(u, 0, 1) * [...orig].length);
    return { ...e, text: [...text].slice(0, k).join(""), originalText: [...orig].slice(0, ko).join("") };
  }
  if (e.type === "image") return { ...e, opacity: num(e.opacity, 100) * minJerk(u) };
  const pts = absPoints(e);
  if (pts) {
    const ease = e.type === "arrow" ? (v: number) => clamp(dragEase(v, 0.03), 0, 1) : minJerk;
    const part = partialPolyline(pts, ease(u));
    return {
      ...withPoints(e, part),
      // 线画完了才连上两端、闭合的线才填色。
      ...(e.type === "arrow" ? { startBinding: null, endBinding: null } : {}),
      ...(e.type === "line" && u < 1 ? { backgroundColor: "transparent" } : {}),
    };
  }
  const k = dragEase(u);
  return { ...e, width: Math.max(1, num(e.width) * k), height: Math.max(1, num(e.height) * k) };
}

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
  if (a.type === "image" && b.type === "image" && a.fileId !== b.fileId) {
    out.opacity = num(k < 0.5 ? a.opacity : b.opacity, 100) * Math.abs(1 - 2 * k);
  }
  return out;
}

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
      return seg.to;
    case "draw":
      return seg.to && drawing(seg.to, u);
    case "fade":
      return seg.to && { ...seg.to, opacity: num(seg.to.opacity, 100) * minJerk(u) };
    case "remove":
      return seg.from && { ...seg.from, opacity: num(seg.from.opacity, 100) * (1 - minJerk(u)) };
    case "tween":
      return seg.from && seg.to ? tween(seg.from, seg.to, u) : seg.to;
    case "along": {
      if (!seg.to) return null;
      const base = seg.from ? tween(seg.from, seg.to, u) : seg.to;
      const p = pointAt(seg.path ?? [], minJerk(u));
      return { ...base, x: p.x - num(base.width) / 2, y: p.y - num(base.height) / 2 };
    }
  }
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
  seconds?: (sentence: string) => number | undefined;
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

export function buildTimeline(run: readonly TraceStep[], materialize: Materialize, opts: TimelineOptions = {}): Timeline {
  const state = new Map<string, El>();
  const tracks = new Map<string, Seg[]>();
  const cues: CueSeg[] = [];
  const camera: CameraKey[] = [];
  const steps: StepInfo[] = [];
  const firstSeen: string[] = [];
  const push = (id: string, seg: Seg) => {
    let list = tracks.get(id);
    if (!list) {
      list = [];
      tracks.set(id, list);
      firstSeen.push(id);
    }
    list.push(seg);
  };

  const v2 = run[0]?.v === 2;
  if (v2 && run[0].base) {
    const baseEls = (run[0].base.elements ?? []).filter((e) => !e.isDeleted);
    const made = materialize(run[0].base.pending ?? [], baseEls);
    for (const e of [...baseEls, ...made]) {
      state.set(e.id, e);
    }
    for (const [id, e] of state) push(id, { t0: -Infinity, t1: -Infinity, mode: "cut", from: null, to: e });
  }
  const initial = union([...state.values()].filter(visible).map(boxOf));

  let t = LEAD_IN;
  run.forEach((rec, si) => {
    const start = t;
    const say = typeof rec.say === "string" ? rec.say.trim() : "";
    const ss = say ? sentences(say) : [];
    const heard = ss.map((text) => opts.seconds?.(text));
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

      // 删掉的：淡出（框里的标签跟着走）。
      const setIds = new Set([...(beat.set ?? []), ...(beat.setPending ?? [])].map((e) => e.id));
      const drops = new Set(beat.drop ?? []);
      for (const id of [...drops]) if (state.has(`${id}-label`) && !setIds.has(`${id}-label`)) drops.add(`${id}-label`);
      const fade = given ?? FADE;
      for (const id of drops) {
        const prev = state.get(id);
        if (!prev) continue;
        // 删了又在同一拍里重建（箭头退回骨架重连）：不是删除，是变化。
        if (setIds.has(id)) continue;
        push(id, { t0, t1: t0 + fade, mode: "remove", from: prev, to: null });
        touched.push(boxOf(prev));
        state.delete(id);
        end = Math.max(end, t0 + fade);
      }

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
        if (!prev) entries.push(e);
        else if (!same(prev, e)) changes.push([prev, e]);
        state.set(e.id, e);
      }

      // 画进来：一个接一个；图章的部件和它一起画，标签在框画完后打字。
      const enter = beat.enter ?? "draw";
      const entryIds = new Set(entries.map((e) => e.id));
      const tops = entries.filter((e) => !parentOf(e) || !entryIds.has(parentOf(e)!));
      const kids = new Map<string, El[]>();
      for (const e of entries) {
        const p = parentOf(e);
        if (p && entryIds.has(p)) kids.set(p, [...(kids.get(p) ?? []), e]);
      }
      if (enter === "none") {
        for (const e of entries) push(e.id, { t0, t1: t0, mode: "cut", from: null, to: e });
      } else if (enter === "fade") {
        const t1 = t0 + (given ?? FADE);
        for (const e of entries) push(e.id, { t0, t1, mode: "fade", from: null, to: e });
        if (entries.length) end = Math.max(end, t1);
      } else {
        const plan = tops.map((e) => {
          const own = kids.get(e.id) ?? [];
          const parts = own.filter((k) => !(typeof k.containerId === "string" && k.containerId === e.id));
          const labels = own.filter((k) => typeof k.containerId === "string" && k.containerId === e.id);
          const body = Math.max(e.customData?.dockStamp ? 0.7 : drawSeconds(e), ...parts.map(drawSeconds));
          const typing = labels.reduce((n, l) => Math.max(n, drawSeconds(l)), 0);
          return { e, parts, labels, body, typing };
        });
        const total = plan.reduce((n, p) => n + p.body + p.typing, 0);
        const scale = given !== undefined ? (total > 0 ? given / total : 0) : total > MAX_DRAW_BEAT ? MAX_DRAW_BEAT / total : 1;
        let c = t0;
        for (const p of plan) {
          const tb = c + p.body * scale;
          const mode: Mode = p.e.customData?.dockStamp ? "cut" : "draw";
          push(p.e.id, { t0: c, t1: mode === "cut" ? c : tb, mode, from: null, to: p.e });
          for (const part of p.parts) push(part.id, { t0: c, t1: tb, mode: "draw", from: null, to: part });
          const tl = tb + p.typing * scale;
          for (const l of p.labels) push(l.id, { t0: tb, t1: tl, mode: "draw", from: null, to: l });
          c = tl;
        }
        end = Math.max(end, c);
      }
      for (const e of entries) touched.push(boxOf(e));

      // 变化：补间；move 的那个沿路径走。
      const moving = beat.op === "move" && typeof beat.target === "string" ? beat.target : null;
      const path = beat.path?.map(([x, y]) => ({ x, y }));
      for (const [prev, next] of changes) {
        const keys = changedKeys(prev, next);
        const quiet = keys.every((k) => QUIET.has(k));
        const along = !!(moving && next.id === moving && path && path.length >= 2);
        const seg: Seg = along
          ? { t0, t1: t0 + (given ?? ALONG), mode: "along", from: prev, to: next, path }
          : { t0, t1: quiet ? t0 : t0 + (given ?? UPDATE), mode: given === 0 || quiet ? "cut" : "tween", from: prev, to: next };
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
        if (!quiet || along) {
          end = Math.max(end, seg.front ?? seg.t1);
          touched.push(boxOf(prev), boxOf(next));
        }
      }

      // 导演提示。
      if (beat.cue) {
        const cue = beat.cue;
        const t1 = t0 + (given ?? cueSeconds(cue, state));
        if (cue.kind === "camera" || cue.kind === "focus") {
          explicitCamera = true;
          const ids = cue.kind === "focus" ? (cue.ids ?? []) : Array.isArray(cue.fit) ? cue.fit : null;
          let rect: Rect | null = null;
          if (cue.rect) {
            rect = { x: cue.rect.x, y: cue.rect.y, width: cue.rect.width, height: cue.rect.height ?? 0 };
          } else if (ids) {
            rect = union(ids.map((id) => state.get(id)).filter((e): e is El => !!e).map(boxOf));
          } else {
            rect = union([...state.values()].filter(visible).map(boxOf));
          }
          if (rect) camera.push({ t0, t1, target: { all: null, focus: null, explicit: rect, padding: cue.padding ?? 60 } });
        } else {
          cues.push({ t0, t1, cue });
        }
        end = Math.max(end, t1);
      }

      prevEnd = end - start;
      lastEnd = Math.max(lastEnd, prevEnd);
    }

    const length = Math.max(speech, lastEnd, num(rec.duration)) + num(rec.pause);
    const stepEnd = start + Math.max(length, 0.6);
    if (!explicitCamera && touched.length) {
      const all = union([...state.values()].filter(visible).map(boxOf));
      camera.push({ t0: start, t1: start + CAMERA, target: { all, focus: union(touched), explicit: null, padding: 60 } });
    }
    // 字幕：一句一句，按音节比例分时间。
    let st = start;
    const sentInfo = ss.map((text, i) => {
      const d = lengths[i];
      const info = { text, t0: st, t1: st + d + SENTENCE_GAP };
      st += d + SENTENCE_GAP;
      return info;
    });
    if (sentInfo.length) sentInfo[sentInfo.length - 1].t1 = Math.max(sentInfo[sentInfo.length - 1].t1, stepEnd);
    steps.push({ say, start, end: stepEnd, sentences: sentInfo });
    t = stepEnd + (si < run.length - 1 ? STEP_GAP : 0);
  });
  const duration = t + TAIL;
  camera.sort((a, b) => a.t0 - b.t0);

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

  const frameAt = (time: number): Frame => {
    const out = new Map<string, El>();
    const finals = new Map<string, El | null>();
    for (const [id, segs] of tracks) {
      let seg: Seg | null = null;
      for (const s of segs) if (s.t0 <= time && (!seg || s.t0 >= seg.t0)) seg = s;
      if (!seg) continue;
      const e = sample(seg, time);
      finals.set(id, seg.to);
      if (e && !e.isDeleted) out.set(id, e);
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
      const a: ActiveCue = { cue: c.cue, p };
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
      } else if (c.cue.kind === "point") {
        const e = c.cue.id ? out.get(c.cue.id) : undefined;
        a.target = e ? center(boxOf(e)) : typeof c.cue.x === "number" && typeof c.cue.y === "number" ? { x: c.cue.x, y: c.cue.y } : undefined;
      } else if (c.cue.kind === "pulse") {
        // 元素自己鼓一下再落回去（线变粗）。
        const s = Math.sin(Math.PI * p);
        for (const id of c.cue.ids ?? (c.cue.id ? [c.cue.id] : [])) {
          const e = out.get(id);
          if (!e) continue;
          if (absPoints(e)) out.set(id, { ...e, strokeWidth: num(e.strokeWidth, 2) * (1 + 1.2 * s) });
          else {
            const k = 1 + 0.14 * s;
            const w = num(e.width);
            const h = num(e.height);
            out.set(id, { ...e, x: num(e.x) - (w * (k - 1)) / 2, y: num(e.y) - (h * (k - 1)) / 2, width: w * k, height: h * k });
            for (const [kid, ke] of out) {
              if (parentOf(ke) !== id) continue;
              const cx = num(e.x) + w / 2;
              const cy = num(e.y) + h / 2;
              const kw = num(ke.width);
              const kh = num(ke.height);
              const kcx = num(ke.x) + kw / 2;
              const kcy = num(ke.y) + kh / 2;
              out.set(kid, {
                ...ke,
                x: cx + (kcx - cx) * k - (kw * k) / 2,
                y: cy + (kcy - cy) * k - (kh * k) / 2,
                width: kw * k,
                height: kh * k,
                ...(typeof ke.fontSize === "number" ? { fontSize: ke.fontSize * k } : {}),
              });
            }
          }
        }
      }
      active.push(a);
    }
    const elements = [...out.values()].sort((a, b) => keyOf(a) - keyOf(b));
    let step = -1;
    steps.forEach((s, i) => {
      if (time >= s.start) step = i;
    });
    const info = steps[step];
    const caption = info?.sentences.find((s) => time >= s.t0 && time < s.t1)?.text ?? null;
    return { elements, caption, step, cues: active };
  };

  return { duration, steps, camera, initial, frameAt };
}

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
}

/** 按视口把镜头关键帧解成一段段移动（默认镜头：已经看得见就不动；整板放不下就只框这一步）。 */
export function resolveCamera(tl: Timeline, view: Viewport, start?: Cam): CamSeg[] {
  const first = tl.initial ?? tl.camera.find((k) => k.target.all || k.target.explicit)?.target.all ?? null;
  let cam: Cam = start ?? (first ? fitCam(first, view, 60, 1) : { cx: 0, cy: 0, zoom: 1 });
  const out: CamSeg[] = [{ t0: -Infinity, t1: -Infinity, from: cam, to: cam }];
  for (const k of tl.camera) {
    let next: Cam | null = null;
    if (k.target.explicit) {
      const r = k.target.explicit;
      const rect = r.height > 0 ? r : { ...r, height: (r.width * view.height) / view.width };
      next = fitCam(rect, view, k.target.padding, 2);
    } else {
      const shown = camRect(cam, view);
      const pad = view.pad ?? { top: 0, right: 0, bottom: 0, left: 0 };
      const safe = { x: shown.x + pad.left / cam.zoom, y: shown.y + pad.top / cam.zoom, width: shown.width - (pad.left + pad.right) / cam.zoom, height: shown.height - (pad.top + pad.bottom) / cam.zoom };
      if (k.target.focus && inside(k.target.focus, safe) && cam.zoom >= READABLE) continue;
      const all = k.target.all ? fitCam(k.target.all, view, k.target.padding, 1) : null;
      next = all && all.zoom >= READABLE ? all : k.target.focus ? fitCam(k.target.focus, view, k.target.padding, 1) : all;
    }
    if (!next) continue;
    // 远距离换场景：多给点时间（cameraAt 里还会先拉远再推近）。
    const travel = Math.hypot(next.cx - cam.cx, next.cy - cam.cy) * Math.min(cam.zoom, next.zoom);
    const t1 = k.t1 + Math.min(1.2, Math.max(0, travel - view.width) / 3000);
    out.push({ t0: k.t0, t1, from: cam, to: next });
    cam = next;
  }
  return out;
}

export function cameraAt(segs: readonly CamSeg[], t: number): Cam {
  let seg = segs[0];
  for (const s of segs) if (s.t0 <= t) seg = s;
  if (!seg) return { cx: 0, cy: 0, zoom: 1 };
  if (t >= seg.t1) return seg.to;
  const u = minJerk(progress(t, seg.t0, seg.t1));
  // 缩放按对数插值，镜头推拉更匀；离得远（屏幕上要划过好几屏）时中途拉远一些再推近，不是一下甩过去。
  let zoom = Math.exp(lerp(Math.log(seg.from.zoom), Math.log(seg.to.zoom), u));
  const travel = Math.hypot(seg.to.cx - seg.from.cx, seg.to.cy - seg.from.cy) * Math.min(seg.from.zoom, seg.to.zoom);
  if (travel > 1500) zoom *= 1 - clamp((travel - 1500) / (travel + 1500), 0, 0.7) * Math.sin(Math.PI * u);
  return { cx: lerp(seg.from.cx, seg.to.cx, u), cy: lerp(seg.from.cy, seg.to.cy, u), zoom };
}

/** Excalidraw 的 appState：`屏幕 = (场景 + scroll) × zoom`。 */
export function camToAppState(cam: Cam, view: Viewport): { scrollX: number; scrollY: number; zoom: { value: number } } {
  return {
    scrollX: view.width / (2 * cam.zoom) - cam.cx,
    scrollY: view.height / (2 * cam.zoom) - cam.cy,
    zoom: { value: cam.zoom },
  };
}

export function stepAt(tl: Timeline, t: number): number {
  let step = -1;
  tl.steps.forEach((s, i) => {
    if (t >= s.start) step = i;
  });
  return step;
}

export const latestRun = (trace: readonly TraceStep[] | undefined): TraceStep[] => {
  if (!trace || trace.length === 0) return [];
  const last = trace[trace.length - 1]?.runId;
  return last ? trace.filter((s) => s.runId === last) : [];
};

export const freshRun = (trace: readonly TraceStep[] | undefined, rev: number): TraceStep[] | null => {
  const run = latestRun(trace);
  return run.length && run[run.length - 1].targetRev === rev ? run : null;
};
