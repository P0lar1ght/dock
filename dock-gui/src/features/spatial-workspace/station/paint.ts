// 工位怎么画：给一幕（now.ts 的 Scene）和「演了多久」，画出他手上那样东西，回他该摆什么样子（Out），人由 Station 画在最前面。
// 坐标：脚底那条地面是 y = 0，节点左边是 x = 0；字号是节点的像素，跟着画布缩放。
// 颜色跟 theater 一样写浅色值，经 Brush 按主题换；人、物件、真画面不换色。

import { C, INK, clamp, drawBubble, mix, movedBy, propSize, type CastState, type Mood, type PoseName, type PropKind, type Pt } from "dock-core/sketch";
import { CODE, boilSeed, ease, grip, part, pop, type Brush } from "../theater/brush";
import type { Kind, Now, Run, Scene } from "./now";
import { say } from "./moves";

/** 台面：人站哪、东西摆哪。 */
export interface Place {
  w: number;
  /** 地面离节点顶多高。 */
  feet: number;
  /** 大人画多大（1 = 208px）。 */
  k: number;
  px: number;
  bx: number;
  bw: number;
  bh: number;
}
export function placeOf(w: number, feet: number): Place {
  const k = Math.min(0.72, (feet * 0.78) / 208);
  const bx = Math.round(56 + 78 * k);
  return { w, feet, k, px: Math.round(8 + 50 * k), bx, bw: w - bx - 3, bh: feet - 6 };
}

export interface Stage {
  scene: Scene;
  /** 这一幕演了多久 / 完了多久（秒）；没完是 null。 */
  e: number;
  done: number | null;
  /** 一直在走的钟。 */
  clock: number;
  clue: string;
  /** 在想下一步、又没有思考文字：刚才那样东西淡淡地留在后面。 */
  behind?: Scene;
  /** 真画面（截图、实时帧）；没有回 null。 */
  picture: HTMLImageElement | null;
  /** 实时画面上刚变过的那块（0–1）、变了多久：凑近看它。 */
  focus?: { at: Pt; for: number };
  /** 桌面是谁的：「你的电脑」/「vps 的桌面」。 */
  owner: string;
  sleeve: string;
  place: Place;
}
/** 他该摆什么样子。`x / k`：站哪、多大（写字时走到纸前面、小一号）。 */
export interface Out {
  pose: PoseName;
  mood: Mood;
  since?: number;
  hold?: PropKind | null;
  emote?: string;
  gaze?: Pt;
  x?: number;
  k?: number;
  flip?: boolean;
  reach?: Pt;
  walk?: CastState["walk"];
  /** 手里的长家伙指到哪；画面里的那只手点在哪。 */
  held?: { kind: "pencil" | "pointer"; to: Pt };
  glove?: { tip: Pt; press: number; away: number };
  lens?: { at: Pt; row: string; left: number };
}

export const LOOK: Record<Kind, { icon: PropKind; tone: string; tint: string; name: string }> = {
  note: { icon: "letter", tone: C.orangeD, tint: "#fff9db", name: "刚收到" },
  think: { icon: "bulb", tone: C.violetD, tint: "#f3f0ff", name: "在想" },
  say: { icon: "scroll", tone: C.brownD, tint: "#fff9db", name: "在回你" },
  look: { icon: "document", tone: C.blueD, tint: "#e7f5ff", name: "在看" },
  scan: { icon: "magnifier", tone: C.blueD, tint: "#e7f5ff", name: "在找" },
  edit: { icon: "pencil", tone: C.greenD, tint: "#ebfbee", name: "在改" },
  run: { icon: "gears", tone: C.tealD, tint: "#e6fcf5", name: "在跑" },
  web: { icon: "globe", tone: C.blueD, tint: "#e7f5ff", name: "在网页上" },
  desk: { icon: "monitor", tone: C.violetD, tint: "#f3f0ff", name: "在操作电脑" },
  plan: { icon: "clipboard", tone: C.orangeD, tint: "#fff9db", name: "列清单" },
  kid: { icon: "letter", tone: C.violetD, tint: "#f3f0ff", name: "派人" },
  memory: { icon: "notebook", tone: C.pinkD, tint: "#fff0f6", name: "在回想" },
  wait: { icon: "hourglass", tone: C.grayD, tint: "#f8f9fa", name: "等结果" },
  ask: { icon: "sign", tone: C.orangeD, tint: "#fff4e6", name: "问你" },
  tool: { icon: "toolbox", tone: C.tealD, tint: "#e6fcf5", name: "用工具" },
};
const ACTS = new Set(["open", "click", "type", "key", "scroll", "drag", "pick", "hover", "launch", "back"]);
/** 一次调用里连着做几下：每下演这么久。 */
const MOVE = 0.85;
/** 当背景留着的那一幕按「早就演完了」画：手收回去，按钮也不留。 */
const STALE = 60;

/** 这一幕至少演多久才换下一幕：一口气跑一串小工具时不闪。 */
export function dwell(s: Scene): number {
  if (s.kind === "edit") return s.open ? 0.6 : 1.9;
  if (s.kind === "web" || s.kind === "desk") return Math.min(3.2, Math.max(1.1, s.moves.length * MOVE));
  if (s.kind === "note") return 1.6;
  return s.kind === "think" ? 0.8 : 1.15;
}

const CJK = /[\u4e00-\u9fff]/;
/** 代码用等宽，人话用手写。 */
const fontOf = (s: string) => (CJK.test(s) ? undefined : CODE);

export function paintScene(b: Brush, s: Stage): Out {
  const { scene: g, e, clock, place: P } = s;
  const come = pop(e, 0, 0.42);
  const seed = g.open ? boilSeed(clock, 5) : 5;
  const l = LOOK[g.kind];
  const into = (f: () => void) => b.at((1 - come) * 56, 0, f, { a: clamp(e / 0.14) });
  switch (g.kind) {
    case "note":
      into(() => {
        const lines = b.wrap(g.text, P.bw - 44, 18, 4);
        const h = 48 + lines.length * 25;
        b.slab(P.bx + 6, -h - 16, P.bw - 16, h, "#fff9db", 12, 5);
        b.pen(4, (p) => p.rect(P.bx + 6, -h - 16, P.bw - 16, h, 4, { fill: "#fff9db", w: 2.2 }), 1, 2.2, 0.8);
        b.text("你说", P.bx + 22, -h + 4, 13, { color: "#adb5bd" });
        lines.forEach((x, k) => b.text(x, P.bx + 22, -h + 29 + k * 25, 18));
      });
      return { pose: "read", hold: "letter", mood: "curious", since: e, emote: "" };
    case "think":
      return think(b, s, come, seed);
    case "edit":
      return edit(b, s, into, seed);
    case "say":
      return letter(b, s, into, seed);
    case "run":
      return machine(b, s, into);
    case "web":
    case "desk":
      return screen(b, s, into);
    default:
      return sheet(b, s, into, l);
  }
}

function paper(b: Brush, P: Place, h: number, cap: string, tone: string, tint: string, seed: number, right = "") {
  b.slab(P.bx + 2, -h + 2, P.bw - 4, h - 9, "#ffffff", 13, 5);
  b.pen(seed, (p) => {
    p.rect(P.bx, -h, P.bw, h - 7, 8, { fill: "#ffffff", w: 2.2 });
    p.poly([[P.bx + 3, -h + 33], [P.bx + P.bw - 3, -h + 33], [P.bx + P.bw - 5, -h + 3], [P.bx + 5, -h + 3]], { fill: tint, ink: false });
  }, 1, 2.2, 0.7);
  const rw = right ? b.measure(right, 14.5, fontOf(right)) + 12 : 0;
  b.text(b.fit(cap, P.bw - 26 - rw, 16), P.bx + 13, -h + 19, 16, { color: tone });
  if (right) b.text(right, P.bx + P.bw - 12, -h + 19, 14.5, { font: fontOf(right), align: "right", color: tone });
}
const clipBox = (b: Brush, x: number, y: number, w: number, h: number, draw: () => void) => {
  const { ctx } = b;
  ctx.save();
  ctx.beginPath();
  ctx.rect(x, y, w, h);
  ctx.clip();
  draw();
  ctx.restore();
};

function think(b: Brush, s: Stage, come: number, seed: number): Out {
  const { scene: g, e, place: P, clock } = s;
  // 没有思考文字也照样成立：他对着刚看过的那样东西在想。
  if (!g.text && s.behind) {
    const was = s.behind;
    b.at(0, 0, () => void paintScene(b, { ...s, scene: was, e: STALE, done: STALE, behind: undefined }), { a: mix(1, 0.38, ease(e, 0, 0.5)) });
  }
  if (g.text) {
    const size = 16.5;
    const lines = b.wrap(g.text, P.bw - 58, size, s.clue ? 3 : 4);
    const h = Math.min(P.bh - 8, 44 + lines.length * 23);
    const box = { x: P.bx + 6, y: -P.bh + 4, w: P.bw - 14, h };
    const head: Pt = [P.px + 24 * P.k, -200 * P.k];
    b.at(head[0], head[1], () => b.at(-head[0], -head[1], () => b.pen(seed, (p) => drawBubble(p, "thought", box, [P.px + 32 * P.k, -196 * P.k], clock, "#ffffff"), 1, 2.1)), { k: come });
    let n = Math.floor(e * 30);
    lines.forEach((x, k) => {
      b.text(x.slice(0, Math.max(0, n)), box.x + 27, box.y + box.h / 2 + (k - (lines.length - 1) / 2) * 23, size);
      n -= x.length;
    });
  }
  if (s.clue && (g.text || !s.behind)) {
    const str = b.fit(s.clue, P.bw - 60, 13, fontOf(s.clue));
    const w = b.measure(str, 13, fontOf(s.clue)) + 30;
    b.at(P.bx + 18, g.text ? -34 : -P.bh / 2, () => {
      b.slab(0, -13, w, 26, "#fff3bf", 8, 3);
      b.pen(4, (p) => p.rect(0, -13, w, 26, 3, { fill: "#fff3bf", w: 1.7 }), 1, 1.7, 0.6);
      b.text(str, 18, 1, 13, { font: fontOf(s.clue), color: "#5c4a00" });
      b.pen(8, (p) => p.ellipse(8, -10, 3.6, 3.6, { fill: C.red, w: 1.5 }), 1, 1.5, 0.4);
    }, { k: pop(e, 0.12, 0.4), rot: -1.4 });
  }
  // 想久了换着样子想。
  const turn = e % 16;
  if (turn > 11) return { pose: "cross", mood: "thinking", since: turn - 11, gaze: [0.8, 0.1], emote: "" };
  if (turn > 7) return { pose: "scratch", mood: "confused", since: turn - 7, gaze: [0.7, -0.6], emote: "" };
  return { pose: "think", mood: "thinking", since: e, gaze: [0.7, -0.6], emote: g.text ? "" : "dots" };
}

const ROW = 19;
function sheet(b: Brush, s: Stage, into: (f: () => void) => void, l: (typeof LOOK)[Kind]): Out {
  const { scene: g, e, clock, place: P } = s;
  const many = g.names.length > 1 && (g.kind === "look" || g.kind === "scan" || g.kind === "memory");
  const rows = many ? g.names.slice(-12).map((text) => ({ text, hot: false })) : g.rows;
  const room = Math.max(2, Math.floor((P.bh - 56) / ROW));
  const top = -P.bh + 49;
  const hot = rows.findIndex((r) => r.hot);
  const u = g.open ? Math.min(0.45, e / 3) : clamp(e / 1.7);
  const lit = u > 0.5 && hot >= 0;
  const from = many ? Math.max(0, rows.length - room) : clamp((hot < 0 ? 0 : hot) - Math.floor(room / 2), 0, Math.max(0, rows.length - room));
  const view = mix(0, from, ease(u, 0.2, 0.5));
  const yOf = (k: number) => top + (k - view) * ROW;
  into(() => {
    if (many) for (let k = Math.min(3, g.names.length) - 1; k > 0; k--) b.pen(20 + k, (p) => p.rect(P.bx + k * 5, -P.bh - k * 4, P.bw - 6, P.bh - 20, 8, { fill: "#ffffff", w: 1.9 }), 1, 1.9, 0.7);
    paper(b, P, P.bh, g.cap, l.tone, l.tint, g.open ? boilSeed(clock, 5) : 5, g.right);
    clipBox(b, P.bx + 3, -P.bh + 35, P.bw - 6, P.bh - 46, () => {
      rows.forEach((r, k) => {
        const y = yOf(k);
        if (y < -P.bh + 26 || y > 4) return;
        if (r.hot && lit) b.marker(P.bx + 8, y - 9.5, (P.bw - 18) * ease(u, 0.5, 0.72), 19, "#ffec99");
        if (many) b.text("✓", P.bx + 15, y, 13, { color: C.greenD });
        const text = r.text.replace(/\t/g, "  ");
        const f = fontOf(text);
        const x = P.bx + (many ? 32 : 14);
        b.text(b.fit(text, P.bw - (many ? 46 : 28), 13, f), x, y, 13, { font: f, color: r.hot && lit ? "#212529" : lit ? "#adb5bd" : "#495057" });
      });
      if (!rows.length) b.text(g.open ? ".".repeat(1 + (Math.floor(clock * 4) % 3)) : !g.ok ? "没成" : g.kind === "kid" ? "人已经去了，等他回来" : "做完了", P.bx + P.bw / 2, -P.bh / 2 + 12, g.open ? 30 : 17, { align: "center", color: "#adb5bd" });
    });
  });
  if (g.kind === "memory") return { pose: "read", hold: "notebook", mood: "calm", since: e, emote: "" };
  if (g.kind === "kid") return e < 1.8 ? { pose: "point", mood: "determined", since: e, emote: "" } : { pose: "cross", mood: "calm", since: e - 1.8, gaze: [1, 0.1], emote: "" };
  if (g.kind === "wait") return { pose: "sip", mood: "calm", since: e, emote: "" };
  const at = hot >= 0 && u > 0.45 ? hot : mix(0, Math.min(rows.length - 1, room - 1), u);
  const y = clamp(yOf(Math.max(0, at)), top, -16);
  const row = rows[clamp(Math.round((y - top) / ROW + view), 0, Math.max(0, rows.length - 1))]?.text ?? "";
  const rw = Math.min(P.bw - 80, b.measure(row, 13, fontOf(row)));
  if (g.kind === "scan" && !many && rw > 60) return { pose: "search", mood: lit ? "happy" : "curious", hold: null, emote: "", reach: [70, -118], lens: { at: [P.bx + 34 + (rw - 30) * (0.25 + 0.5 * u) + Math.sin(clock * 2.2) * 6, y], row, left: P.bx + 14 } };
  return { pose: "point", mood: lit ? "surprised" : "calm", hold: null, emote: "", reach: [66, -132], held: { kind: "pointer", to: [P.bx + 9 + Math.sin(clock * 4) * 2.5, y + 5] } };
}

// ---- 写字：人站在纸的下半截，举着笔往上写；写过的都在他头顶上，谁也不挡。

/** 写字时人缩成几成、正在写的那行离地多高。 */
const SMALL = 0.7;
const nibY = (P: Place) => -(P.k * SMALL * 218 + 4);
function scribe(e: number, tip: Pt, clock: number, P: Place): Out {
  const nib: Pt = [tip[0], tip[1] + Math.sin(clock * 34) * 1.5];
  const near = ease(e, 0.05, 0.45);
  const k = mix(P.k, P.k * SMALL, near);
  const x = mix(P.px, clamp(nib[0] + 48 * k, P.bx + 26, P.bx + P.bw - 30), near);
  const over = ease((nib[0] - x) / k, -34, 34);
  const l = grip([Math.min(-20, (nib[0] - x) / k), nib[1] / k], -1, 62);
  const r = grip([Math.max(20, (nib[0] - x) / k), nib[1] / k], 1, 62);
  return { pose: "write", mood: "determined", hold: null, emote: "", x, k, reach: [mix(l[0], r[0], over), mix(l[1], r[1], over) - 34 * Math.sin(Math.PI * over)], ...(near > 0.85 ? { held: { kind: "pencil" as const, to: nib } } : {}), walk: { phase: x / 16, amount: 0.4 } };
}
/** 写完了：从纸前面走回原位。 */
function stroll(t: number, from: number, P: Place): Out {
  const back = ease(t, 0, 0.7);
  return { pose: back > 0.9 ? "hips" : "stand", mood: "proud", emote: "", x: mix(from, P.px, back), k: mix(P.k * SMALL, P.k, back), flip: back < 0.95, walk: { phase: back * 13, amount: back < 1 ? 0.9 : 0 } };
}

function edit(b: Brush, s: Stage, into: (f: () => void) => void, seed: number): Out {
  const { scene: g, e, clock, place: P } = s;
  const l = LOOK.edit;
  const size = 14.5;
  const line = 25;
  const room = P.bw - 32;
  const base = nibY(P);
  const x0 = P.bx + 14;
  const put = (str: string, y: number, color: string, tint: string | null, a = 1) => {
    const f = fontOf(str);
    if (tint) b.marker(x0 - 7, y - 11.5, b.measure(str, size, f) + 14, 23, tint, 0.85);
    b.text(str, x0, y, size, { font: f, color, a });
  };
  // 模型还在写：写到哪露到哪。
  if (g.open && g.live.length) {
    const lines = g.live.map((x) => b.fit(x.trimEnd(), room, size, fontOf(x)));
    into(() => {
      paper(b, P, P.bh, g.cap, l.tone, l.tint, seed, g.right);
      clipBox(b, P.bx + 3, -P.bh + 35, P.bw - 6, P.bh - 46, () => lines.forEach((x, k) => x.trim() && put(x, base + (k - lines.length + 1) * line, "#2b8a3e", k === lines.length - 1 ? "#d3f9d8" : null)));
    });
    const last = lines[lines.length - 1] ?? "";
    return scribe(e, [x0 + b.measure(last, size, fontOf(last)), base + 8], clock, P);
  }
  // 写完了：划掉旧的、写上新的；别的压成几道浅线，数字说清一共改了多少。
  const a = e - 0.3;
  const old = g.old ? b.fit(g.old, room, size, fontOf(g.old)) : "";
  const fresh = g.fresh.map((x) => b.fit(x, room, size, fontOf(x)));
  const t1 = old ? 0.45 : 0.02;
  const chars = Math.max(1, fresh.reduce((n, x) => n + x.length, 0));
  const span = clamp(chars / 60, 0.35, 0.9);
  const strike = old ? part(a, 0, 0.35) : 1;
  const wrote = Math.floor(clamp((a - t1) / span) * chars);
  const fin = a >= t1 + span;
  let row = 0;
  let left = wrote;
  if (a >= t1 && fresh.length) {
    row = 1;
    while (row < fresh.length && left >= fresh[row - 1].length) left -= fresh[row++ - 1].length;
  }
  const settle = fin ? ease(a, t1 + span, t1 + span + 0.4) : 0;
  const o = old ? 1 : 0;
  const y0 = mix(base - Math.max(0, row - 2 + o) * line, -P.bh + 50, settle);
  const yOf = (k: number) => y0 + (k - 1 + o) * line;
  const rest = Math.max(0, g.add - fresh.length);
  into(() => {
    paper(b, P, P.bh, g.cap, g.ok ? l.tone : C.redD, g.ok ? l.tint : "#ffe3e3", 5, g.ok ? g.right : "没改成");
    clipBox(b, P.bx + 3, -P.bh + 35, P.bw - 6, P.bh - 46, () => {
      if (old) {
        const y = yOf(0);
        const w = b.measure(old, size, fontOf(old));
        put(old, y, strike > 0.6 ? "#e03131" : "#495057", null, strike >= 1 ? 0.55 : 1);
        if (strike > 0) b.pen(9, (p) => p.curve([[x0 - 5, y + 2], [x0 + w / 2, y - 3], [x0 + w + 5, y + 2]], { ink: C.redD, w: 2.9 }), strike);
      }
      let n = wrote;
      fresh.forEach((x, k) => {
        const str = x.slice(0, Math.max(0, n));
        n -= x.length;
        if (str.trim()) put(str, yOf(k + 1), "#2b8a3e", "#d3f9d8");
      });
      if (settle > 0) for (let k = 0; k < Math.min(4, rest); k++) b.pen(60 + k, (p) => p.line([[x0, yOf(fresh.length + 1 + k * 0.55)], [x0 + 70 + ((k * 73) % 130), yOf(fresh.length + 1 + k * 0.55)]], { ink: "#8ce99a", w: 4.4, alpha: 0.6 }), ease(settle, k * 0.15, k * 0.15 + 0.4), 4.4, 0.6);
    });
  });
  if (a < -0.1 || !fresh.length) return { pose: "stand", mood: "calm", emote: "" };
  const now = row ? fresh[row - 1].slice(0, left) : old;
  const nib = x0 + b.measure(now, size, fontOf(row ? fresh[row - 1] : old)) * (row ? 1 : strike);
  if (!fin) return scribe(e, [nib, yOf(row) + 8], clock, P);
  return stroll(a - t1 - span, clamp(nib + 34, P.bx + 26, P.bx + P.bw - 30), P);
}

/** 回你的话：一边写一边往上走。 */
function letter(b: Brush, s: Stage, into: (f: () => void) => void, seed: number): Out {
  const { scene: g, e, clock, place: P } = s;
  const size = 16;
  const line = 23;
  const base = nibY(P);
  const lines = b.wrap((g.live[0] ?? "").replace(/\s*\n+\s*/g, "\n").trimEnd(), P.bw - 34, size).slice(-8);
  const last = lines[lines.length - 1] ?? "";
  into(() => {
    paper(b, P, P.bh, g.cap, LOOK.say.tone, LOOK.say.tint, seed, g.right);
    clipBox(b, P.bx + 3, -P.bh + 35, P.bw - 6, P.bh - 46, () => lines.forEach((x, k) => b.text(x, P.bx + 16, (g.open ? base : -26) + (k - lines.length + 1) * line, size, { color: k === lines.length - 1 && g.open ? INK : "#868e96" })));
  });
  if (!g.open) return { pose: "hips", mood: "happy", emote: "", since: e };
  return { ...scribe(e, [P.bx + 18 + b.measure(last, size), base + 8], clock, P), mood: "happy" };
}

function machine(b: Brush, s: Stage, into: (f: () => void) => void): Out {
  const { scene: g, e, done, clock, place: P } = s;
  const over = done !== null && e > 0.7;
  const bad = over && (!g.ok || !!g.tests?.fail);
  const shake = over || e < 0.35 ? { x: 0, y: 0 } : movedBy("tremble", 0.5, clock);
  const secs = g.took !== null ? g.took / 1000 : Math.max(0, (Date.now() - g.at) / 1000);
  const n = g.tests ? g.tests.pass + g.tests.fail : 0;
  const w = P.bw - 4;
  const h = P.bh - 30;
  const left = -w / 2;
  into(() => b.at(P.bx + P.bw / 2 + shake.x * 0.3, shake.y * 0.3, () => {
    const sd = over ? 2 : boilSeed(clock, 5);
    b.pen(sd, (p) => {
      for (const q of [-1, 1]) p.rect(q * w * 0.36 - 14, -14, 28, 13, 3, { fill: "#868e96" });
      p.rect(left, -h - 10, w, h, 16, { fill: bad ? "#ffe3e3" : over ? "#ebfbee" : "#e6fcf5", w: 2.5 });
      p.rect(left + 14, -h + 25, w - 28, h - 50, 8, { fill: "#fffdf7", w: 2 });
    }, 1, 2.5, 0.8);
    b.at(w * 0.37, -h - 4, () => b.prop("gears", over ? 1 : clock * 2.2, { seed: sd }), { k: 0.38 });
    b.text(b.fit(g.cap, w - 104, 16), left + 17, -h + 8, 16, { color: LOOK.run.tone });
    const y = -h + 43;
    // 一直有得看的：过了多久。测试数得出个数就数，别的报最后一行。
    b.text(secs < 60 ? `${secs.toFixed(secs < 10 ? 1 : 0)} 秒` : `${Math.floor(secs / 60)} 分 ${Math.floor(secs % 60)} 秒`, -left - 24, y, 15, { align: "right", color: "#868e96" });
    if (over) b.at(left + 34, y, () => b.text(bad ? "✗" : "✓", 0, 0, 21, { align: "center", color: bad ? C.redD : C.greenD }), { k: pop(Math.min(done!, e - 0.7), 0, 0.35) });
    else if (!n) b.text(".".repeat(1 + (Math.floor(clock * 4) % 3)), left + 26, y - 2, 22, { color: "#adb5bd" });
    if (n) {
      const x = left + (over ? 52 : 28);
      if (n <= 9) for (let k = 0; k < n; k++) b.pen(20 + k, (p) => p.ellipse(x + 6 + k * 17, y, 6.2, 6.2, { fill: k < g.tests!.pass ? "#69db7c" : "#ff8787", w: 1.6 }), 1, 1.6, 0.6);
      else b.text(g.tests!.fail ? `${g.tests!.pass} 过 · ${g.tests!.fail} 挂` : `${g.tests!.pass} 个都过`, x, y, 16, { color: g.tests!.fail ? C.redD : C.greenD });
    }
    const text = g.text || (over ? (bad ? "没成" : "没有别的输出") : "");
    b.wrap(text, w - 56, 13.5, Math.max(1, Math.floor((h - 84) / 18))).forEach((x, k) => b.text(x, left + 27, y + 24 + k * 18, 13.5, { color: "#868e96" }));
  }));
  if (over) return { pose: bad ? "facepalm" : "thumbs", mood: bad ? "worried" : "happy", since: Math.min(done!, e - 0.7), emote: "" };
  if (e < 1) return { pose: "point", mood: "determined", since: e, emote: "" };
  // 跑久了：抱臂看 → 张望 → 坐下喝咖啡 → 打瞌睡。
  if (e > 45) return { pose: "sleep", mood: "sleepy", since: e - 45 };
  if (e > 14) return { pose: "sip", mood: "calm", since: e - 14, gaze: [1, 0], emote: "" };
  if (e > 8) return { pose: "look", mood: "curious", since: e - 8, gaze: [1, -0.2], emote: "" };
  return { pose: "cross", mood: "calm", since: e - 1, gaze: [1, -0.1], emote: "" };
}

// ---- 浏览器、桌面：画面是真的，手是画的。

/** 真画面贴进框里：太高的先整张、再推近到中间；知道落点就凑过去。回「画面里的一点」落在台上哪。 */
function photo(b: Brush, im: HTMLImageElement, box: { x: number; y: number; w: number; h: number }, at: Pt | null, near: number, whole: boolean, push: number): (p: Pt) => Pt {
  const { x, y, w, h } = box;
  const [iw0, ih0] = [im.naturalWidth || 1, im.naturalHeight || 1];
  const all = Math.min(w / iw0, h / ih0);
  const k = (whole ? all : mix(all, w / iw0, push)) * mix(1, whole ? 2.3 : 2, near);
  const [iw, ih] = [iw0 * k, ih0 * k];
  const f = at ?? [0.5, 0.5];
  const ox = iw <= w ? x + (w - iw) / 2 : clamp(x + w / 2 - f[0] * iw, x + w - iw, x);
  const oy = ih <= h ? y + (h - ih) / 2 : clamp(y + h / 2 - f[1] * ih, y + h - ih, y);
  clipBox(b, x, y, w, h, () => b.ctx.drawImage(im, ox, oy, iw, ih));
  return (p) => [ox + p[0] * iw, oy + p[1] * ih];
}

function screen(b: Brush, s: Stage, into: (f: () => void) => void): Out {
  const { scene: g, e, place: P } = s;
  const desk = g.kind === "desk";
  const l = LOOK[g.kind];
  const m = g.moves;
  const i = clamp(Math.floor(e / MOVE), 0, m.length - 1);
  const now = m[i];
  const ee = i === m.length - 1 ? e - i * MOVE : e % MOVE;
  const box = { x: P.bx + 5, y: -P.bh + 29, w: P.bw - 10, h: P.bh - (desk ? 48 : 38) };
  const im = s.picture;
  let map: (p: Pt) => Pt = (p) => [box.x + p[0] * box.w, box.y + p[1] * box.h];
  into(() => {
    b.slab(box.x - 3, box.y - 24, box.w + 6, box.h + 30, "#ffffff", 13, 5);
    b.pen(5, (p) => {
      if (desk) {
        const cx = P.bx + P.bw / 2;
        p.poly([[cx - 28, box.y + box.h + 4], [cx + 28, box.y + box.h + 4], [cx + 42, -4], [cx - 42, -4]], { fill: "#adb5bd", w: 2.1 });
        p.rect(box.x - 5, box.y - 27, box.w + 10, box.h + 34, 8, { fill: "#495057", w: 2.3 });
      } else p.rect(box.x - 5, box.y - 27, box.w + 10, box.h + 33, 8, { fill: "#f1f3f5", w: 2.2 });
    }, 1, 2.3, 0.7);
    b.ctx.fillStyle = b.color(desk ? "#dee2e6" : "#ffffff");
    b.ctx.fillRect(box.x, box.y, box.w, box.h);
    const opening = now.do === "open" && ee < 0.3 && !desk;
    // 知道落点就凑过去；不知道就看哪块刚变过；都没有：看、读的时候从上到下慢慢扫一遍。
    const near = now.at ?? s.focus?.at ?? null;
    const scan = !near && !desk && (now.do === "look" || now.do === "read") && ee > 1.2 ? 0.5 - 0.5 * Math.cos((ee - 1.2) * 0.45) : null;
    if (im && !opening) map = photo(b, im, box, near ?? (scan === null ? null : [0.36 + 0.28 * scan, 0.12 + 0.76 * scan]), now.at ? ease(ee, 0, 0.35) : s.focus ? ease(s.focus.for, 0, 0.5) * 0.8 : scan === null ? 0 : ease(ee, 1.2, 2.2) * 0.6, desk, now.do === "look" ? ease(ee, 0.7, 1.5) : 1);
    else b.text(now.do === "open" || now.do === "launch" ? "打开中…" : "还没有画面", box.x + box.w / 2, box.y + box.h / 2, 15, { align: "center", color: "#adb5bd" });
    // 看一眼 = 咔嚓一下。
    if (now.do === "look" && im && ee < 0.35) b.at(0, 0, () => { b.ctx.fillStyle = "#ffffff"; b.ctx.fillRect(box.x, box.y, box.w, box.h); }, { a: 0.7 * (1 - ee / 0.35) });
    // 框顶上一行：左边是谁的什么，右边是在干什么。
    const str = m.length > 1 ? say(now) : g.cap;
    const cw = Math.min(box.w * 0.62, b.measure(str, 14.5) + 18);
    const y = box.y - 14;
    const rest = box.w - cw - 14;
    if (desk) {
      const lab = b.fit(`● ${s.owner}${g.place ? ` · ${g.place}` : ""}`, rest, 13);
      const w = b.measure(lab, 13) + 14;
      b.pen(14, (p) => p.rect(box.x + 1, y - 10, w, 20, 6, { fill: "#fff4e6", w: 1.6, ink: C.orangeD }), 1, 1.6, 0.6);
      b.text(lab, box.x + 8, y + 1, 13, { color: C.orangeD });
    } else {
      ["#ff8787", "#ffd43b", "#69db7c"].forEach((c, k) => b.pen(8 + k, (p) => p.ellipse(box.x + 7 + k * 11, y, 3.6, 3.6, { fill: c, w: 1.2 }), 1, 1.2, 0.5));
      if (rest > 80) b.text(b.fit(g.place, rest - 44, 13), box.x + 42, y + 1, 13, { color: "#868e96" });
    }
    b.pen(6, (p) => p.rect(box.x + box.w - cw, y - 11, cw, 22, 7, { fill: l.tint, w: 1.6, ink: l.tone }), 1, 1.6, 0.6);
    b.text(b.fit(str, cw - 14, 14.5), box.x + box.w - cw + 9, y + 1, 14.5, { color: l.tone });
  });
  if (!ACTS.has(now.do)) return { pose: now.do === "read" ? "point" : "look", mood: "curious", since: e, gaze: [1, -0.2], emote: "" };
  const hit = 0.42;
  const press = clamp(1 - Math.abs(ee - hit) / 0.13);
  const tip: Pt = now.at ? map(now.at) : now.do === "open" && !desk ? [box.x + Math.min(120, box.w * 0.4), box.y - 8] : [box.x + box.w - 60, box.y + box.h * 0.45];
  // 不知道在哪，就把那个按钮画出来按；不假装点中了画面上的某处。
  if (!now.at && now.do !== "open" && now.do !== "launch" && now.do !== "back" && e < STALE) {
    const words = now.do === "key" ? now.text.split(" ") : [now.do === "scroll" ? (now.text === "上" ? "↑" : "↓") : now.do === "type" ? now.text || "…" : now.target || "点"];
    let x = tip[0] + 26;
    [...words].reverse().forEach((c, k) => {
      const str = b.fit(c, 100, 17);
      const w = Math.max(36, b.measure(str, 17) + 20);
      x -= w + (k ? 6 : 0);
      b.at(x + w / 2, tip[1] - 5 + press * 3, () => {
        b.pen(5 + k, (p) => {
          p.rect(-w / 2, -13 + (1 - press) * 5, w, 32, 7, { fill: "#ced4da", w: 2 });
          p.rect(-w / 2, -16, w, 31, 7, { fill: now.do === "type" ? "#fff9db" : "#ffffff", w: 2 });
        }, 1, 2, 0.6);
        b.text(str, 0, 0, 17, { align: "center" });
      }, { k: pop(ee, 0, 0.26) });
    });
  }
  const u = (ee - hit) / 0.45;
  if (u > 0 && u < 1) b.at(0, 0, () => b.pen(7, (p) => p.ellipse(tip[0], tip[1], 5 + u * 20, 5 + u * 20, { fill: null, w: 2.6, ink: l.tone }), 1, 2.6, 0.8), { a: 1 - u });
  return { pose: "point", mood: press > 0.1 ? "determined" : "happy", hold: null, emote: "", reach: [clamp((tip[0] - P.px) * 0.22, 40, 74), clamp(tip[1] * 0.8, -165, -100)], glove: { tip, press, away: ease(ee, 0, hit * 0.8) } };
}

// ---- 脚印、远看

export function paintTrail(b: Brush, now: Pick<Now, "runs" | "before">, right: number, y: number, fresh: number): void {
  // 从右往左排：最近的一串贴着右边。
  let x = right;
  const draw = (r: Run, k: number) => {
    const l = LOOK[r.kind];
    if (r.n > 1) {
      const str = `×${r.n}`;
      x -= b.measure(str, 12.5);
      b.text(str, x, y + 1, 12.5, { color: "#868e96" });
      x -= 4;
    }
    const z = propSize(l.icon);
    x -= 20;
    b.at(x + 10, y, () => {
      b.pen(30, (p) => p.ellipse(0, 0, 10, 10, { fill: r.bad ? "#ffe3e3" : l.tint, w: 1.5, ink: r.bad ? C.redD : l.tone }), 1, 1.5, 0.6);
      b.at(0, 6.4, () => b.prop(l.icon, 1), { k: Math.min(12.5 / z.w, 12.5 / z.h) });
    }, { k: k === 0 && r.n === 1 ? pop(fresh, 0, 0.35) : 1 });
    x -= 6;
  };
  [...now.runs].reverse().forEach((r, k) => x > 150 && draw(r, k));
  if (now.before && x > 150) b.text(`前面 ${now.before} 步`, x - 2, y + 1, 12.5, { align: "right", color: "#adb5bd" });
}

/** 拉远了：纸上的字看不清，只留一样大东西。 */
export function paintFar(b: Brush, s: Stage): Out {
  const { scene: g, clock, place: P, e } = s;
  const l = LOOK[g.kind];
  const r = Math.min(P.bh, P.bw) * 0.46;
  const z = propSize(l.icon);
  b.at(P.bx + r + 14, -P.bh / 2 - 4, () => {
    b.pen(boilSeed(clock, 5), (p) => p.ellipse(0, 0, r, r, { fill: l.tint, w: 5, ink: l.tone }), 1, 5, 1);
    b.at(0, r * 0.62, () => b.prop(l.icon, g.kind === "run" ? clock * 2 : clock), { k: (r * 1.24) / Math.max(z.w, z.h) });
  }, { k: pop(e, 0, 0.4) });
  const busy: Partial<Record<Kind, Out>> = { think: { pose: "think", mood: "thinking", emote: "" }, edit: { pose: "write", mood: "determined", emote: "" }, say: { pose: "write", mood: "happy", emote: "" }, run: { pose: "cross", mood: "calm", emote: "" }, note: { pose: "read", hold: "letter", mood: "curious", emote: "" }, memory: { pose: "read", hold: "notebook", mood: "calm", emote: "" } };
  return { since: e, ...(busy[g.kind] ?? { pose: "look", mood: "curious", emote: "" }) };
}
