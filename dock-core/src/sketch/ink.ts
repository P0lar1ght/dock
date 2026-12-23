// 手绘引擎的笔触层：一张画 = 一串「笔画」（Mark），每笔是一条折线，带颜色、粗细、能不能填色。
//
// - 不碰 DOM：同一串笔画能画到 canvas（paint）、能出 SVG（toSvg）、能按进度一笔笔描出来（reveal，顺带给笔尖位置）；
// - 线条像真的墨水：沿长度轻轻走形（wobble），粗细有变化，两头收尖；
// - `seed` 定死就不抖；活着的东西每秒换几次 seed（boil），线条就像逐帧手画的动画那样微微颤。

export type Pt = readonly [number, number];

export const clamp = (v: number, a = 0, b = 1) => Math.min(b, Math.max(a, v));
export const mix = (a: number, b: number, k: number) => a + (b - a) * k;
export const mixPt = (a: Pt, b: Pt, k: number): Pt => [mix(a[0], b[0], k), mix(a[1], b[1], k)];
export const smooth = (u: number) => {
  const x = clamp(u);
  return x * x * (3 - 2 * x);
};
/** 过冲一点再落定（弹簧手感，解析式：能随意拖进度）。 */
export const spring = (u: number, bounce = 0.35) => {
  const x = clamp(u);
  if (x >= 1) return 1;
  const damp = mix(9, 4.2, bounce);
  return 1 - Math.exp(-damp * x) * Math.cos(mix(4, 13, bounce) * x);
};

/** 稳定的伪随机 0–1。 */
export const rnd = (n: number): number => {
  const x = Math.sin(n * 127.1 + 311.7) * 43758.5453;
  return x - Math.floor(x);
};
/** 一维平滑噪声 −1–1。 */
export function noise(x: number, seed: number): number {
  const i = Math.floor(x);
  const f = x - i;
  const a = rnd(i * 1.37 + seed * 17.13) * 2 - 1;
  const b = rnd((i + 1) * 1.37 + seed * 17.13) * 2 - 1;
  return a + (b - a) * (f * f * (3 - 2 * f));
}
export function hash(s: string): number {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) h = Math.imul(h ^ s.charCodeAt(i), 0x01000193);
  return (h >>> 0) % 9973;
}

/** 活的东西每秒换几次 seed。 */
export const BOIL_FPS = 6;
export const boil = (t: number, still = false): number => (still ? 0 : Math.floor(t * BOIL_FPS) % 4);

// ---- 颜色（Excalidraw 色板） ----

export const INK = "#1e1e1e";
export const PAPER = "#ffffff";
export const C = {
  blue: "#a5d8ff", blueD: "#1971c2", violet: "#d0bfff", violetD: "#7048e8", green: "#b2f2bb", greenD: "#2f9e44",
  teal: "#96f2d7", tealD: "#0c8599", orange: "#ffc078", orangeD: "#e8590c", yellow: "#ffec99", yellowD: "#f59f00",
  red: "#ffa8a8", redD: "#e03131", pink: "#fcc2d7", pinkD: "#c2255c", gray: "#dee2e6", grayD: "#868e96", grayL: "#f1f3f5",
  brown: "#e6b588", brownD: "#8a5a2b", wood: "#eac29a", dark: "#495057", night: "#343a40", cream: "#fff9ec",
} as const;

// ---- 笔画 ----

export interface Mark {
  pts: Pt[];
  closed: boolean;
  fill: string | null;
  ink: string | null;
  width: number;
  alpha: number;
  /** 收不收尖（0 = 两头圆）。 */
  taper: number;
  /** 长度（描的时候按它分时间）。 */
  len: number;
  /** 粗细变化用。 */
  seed: number;
  /** 描到哪了（只在 reveal 的结果里有）：填色的透明度。 */
  fillAlpha?: number;
  /** 一组圆头管子（胳膊、腿、手指）：先整组铺墨、再整组铺色，接头处没有内线。 */
  caps?: Cap[];
  /** 文字（道具上的字、标签）。 */
  text?: { value: string; size: number; font: "hand" | "code"; align: "left" | "center"; angle: number };
}

export interface Cap { c: Pt[]; w0: number; w1: number }

export interface Style {
  fill?: string | null;
  /** 墨线颜色；`false` = 不描边，只填色。 */
  ink?: string | false;
  w?: number;
  alpha?: number;
  taper?: number;
  /** 走形的幅度（倍数）。 */
  rough?: number;
}

const length = (pts: readonly Pt[], closed: boolean) => {
  let n = 0;
  for (let i = 1; i < pts.length; i++) n += Math.hypot(pts[i][0] - pts[i - 1][0], pts[i][1] - pts[i - 1][1]);
  if (closed && pts.length > 2) n += Math.hypot(pts[0][0] - pts[pts.length - 1][0], pts[0][1] - pts[pts.length - 1][1]);
  return n;
};

type M = readonly [number, number, number, number, number, number];
const ID: M = [1, 0, 0, 1, 0, 0];
const mul = (a: M, b: M): M => [
  a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1],
  a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3],
  a[0] * b[4] + a[2] * b[5] + a[4], a[1] * b[4] + a[3] * b[5] + a[5],
];

/** 过这些点的光滑曲线（Catmull–Rom），取成密点。 */
export function curvePts(p: readonly Pt[], closed = false, step = 4): Pt[] {
  if (p.length < 3) return [...p];
  const out: Pt[] = [];
  const n = p.length;
  const at = (i: number): Pt => (closed ? p[(i + n) % n] : p[clamp(i, 0, n - 1)]);
  const segs = closed ? n : n - 1;
  for (let i = 0; i < segs; i++) {
    const [a, b, c, d] = [at(i - 1), at(i), at(i + 1), at(i + 2)];
    const k = Math.max(2, Math.min(24, Math.ceil(Math.hypot(c[0] - b[0], c[1] - b[1]) / step)));
    for (let j = 0; j < k; j++) {
      const u = j / k;
      const u2 = u * u;
      const u3 = u2 * u;
      const f = (q: 0 | 1) => 0.5 * (2 * b[q] + (c[q] - a[q]) * u + (2 * a[q] - 5 * b[q] + 4 * c[q] - d[q]) * u2 + (3 * b[q] - a[q] - 3 * c[q] + d[q]) * u3);
      out.push([f(0), f(1)]);
    }
  }
  if (!closed) out.push(p[n - 1]);
  return out;
}

const densify = (p: readonly Pt[], closed: boolean, step = 7): Pt[] => {
  const out: Pt[] = [];
  const n = p.length;
  for (let i = 0; i < (closed ? n : n - 1); i++) {
    const a = p[i];
    const b = p[(i + 1) % n];
    const k = Math.max(1, Math.min(60, Math.ceil(Math.hypot(b[0] - a[0], b[1] - a[1]) / step)));
    for (let j = 0; j < k; j++) out.push(mixPt(a, b, j / k));
  }
  if (!closed) out.push(p[n - 1]);
  return out;
};

/**
 * 一支笔：往 `marks` 里加笔画。坐标是画自己的坐标系；`with` 里可以平移 / 旋转 / 缩放。
 * 颜色写 `C.blue` 这类；线宽是画自己的单位。
 */
export class Pen {
  marks: Mark[] = [];
  private m: M = ID;
  private n = 0;
  private a = 1;
  readonly seed: number;
  readonly w: number;
  readonly rough: number;

  /** `seed`：线条怎么走形；`w`：默认线宽；`rough`：走形幅度。 */
  constructor(seed = 1, w = 3, rough = 1) {
    this.seed = seed;
    this.w = w;
    this.rough = rough;
  }

  at(x: number, y: number, draw: () => void, { rot = 0, sx = 1, sy = sx, alpha = 1 }: { rot?: number; sx?: number; sy?: number; alpha?: number } = {}): this {
    const keep = this.m;
    const ka = this.a;
    const r = (rot * Math.PI) / 180;
    const [c, s] = [Math.cos(r), Math.sin(r)];
    this.m = mul(this.m, [c * sx, s * sx, -s * sy, c * sy, x, y]);
    this.a *= alpha;
    draw();
    this.m = keep;
    this.a = ka;
    return this;
  }
  point([x, y]: Pt): Pt {
    const m = this.m;
    return [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]];
  }
  private scale() {
    return Math.sqrt(Math.abs(this.m[0] * this.m[3] - this.m[1] * this.m[2]));
  }

  /** 密点折线 → 一笔（走形、变换、收下）。 */
  raw(pts: readonly Pt[], closed: boolean, s: Style = {}): this {
    if (pts.length < 2) return this;
    const id = ++this.n;
    const amp = 0.75 * this.rough * (s.rough ?? 1);
    const seed = this.seed * 31 + id * 7;
    let run = 0;
    const total = length(pts, closed) || 1;
    const out: Pt[] = pts.map((p, i) => {
      if (i) run += Math.hypot(p[0] - pts[i - 1][0], p[1] - pts[i - 1][1]);
      // 闭合的线首尾接得上：走形在末尾淡回开头那一处。
      const back = closed ? smooth((run / total - 0.8) / 0.2) : 0;
      const n = (k: number) => mix(noise(run / 26, seed + k) + 0.35 * noise(run / 8, seed + k + 3), noise(0, seed + k) + 0.35 * noise(0, seed + k + 3), back);
      return this.point([p[0] + n(1) * amp, p[1] + n(2) * amp]);
    });
    const width = (s.w ?? this.w) * this.scale();
    const ink = s.ink === false ? null : (s.ink ?? INK);
    this.marks.push({ pts: out, closed, fill: s.fill ?? null, ink, width, alpha: (s.alpha ?? 1) * this.a, taper: s.taper ?? (closed ? 0 : 0.6), len: length(out, closed), seed });
    return this;
  }

  poly = (p: readonly Pt[], s?: Style) => this.raw(densify(p, true), true, s);
  line = (p: readonly Pt[], s?: Style) => this.raw(densify(p, false), false, s);
  /** 光滑的开口线 / 闭合形。 */
  curve = (p: readonly Pt[], s?: Style) => this.raw(p.length < 3 ? densify(p, false) : curvePts(p), false, s);
  blob = (p: readonly Pt[], s?: Style) => this.raw(curvePts(p, true), true, s);

  ellipse(cx: number, cy: number, rx: number, ry = rx, s?: Style, rot = 0): this {
    const n = Math.max(10, Math.min(56, Math.ceil(((rx + ry) * Math.PI) / 5)));
    const r = (rot * Math.PI) / 180;
    const p: Pt[] = [];
    for (let i = 0; i < n; i++) {
      const a = -2.1 + (i / n) * Math.PI * 2;
      const [x, y] = [Math.cos(a) * rx, Math.sin(a) * ry];
      p.push([cx + x * Math.cos(r) - y * Math.sin(r), cy + x * Math.sin(r) + y * Math.cos(r)]);
    }
    return this.raw(p, true, s);
  }
  /** 圆弧（度，0 = 右，顺时针）。 */
  arc(cx: number, cy: number, rx: number, a0: number, a1: number, s?: Style, ry = rx): this {
    const n = Math.max(6, Math.ceil((Math.abs(a1 - a0) / 360) * Math.max(14, (rx * 6.3) / 5)));
    const p: Pt[] = [];
    for (let i = 0; i <= n; i++) {
      const a = (mix(a0, a1, i / n) * Math.PI) / 180;
      p.push([cx + Math.cos(a) * rx, cy + Math.sin(a) * ry]);
    }
    return this.raw(p, false, s);
  }
  rect(x: number, y: number, w: number, h: number, r = 0, s?: Style): this {
    const k = Math.min(r, w / 2, h / 2);
    if (k <= 0) return this.poly([[x, y], [x + w, y], [x + w, y + h], [x, y + h]], s);
    const p: Pt[] = [];
    const corner = (cx: number, cy: number, a0: number) => {
      const n = Math.max(3, Math.ceil(k / 4));
      for (let i = 0; i <= n; i++) {
        const a = ((a0 + (i / n) * 90) * Math.PI) / 180;
        p.push([cx + Math.cos(a) * k, cy + Math.sin(a) * k]);
      }
    };
    corner(x + w - k, y + k, -90);
    corner(x + w - k, y + h - k, 0);
    corner(x + k, y + h - k, 90);
    corner(x + k, y + k, 180);
    return this.raw(densify(p, true), true, s);
  }
  /** 一截圆头管子（袖子、裤腿）：给中线，粗细从 w0 到 w1。 */
  tube(center: readonly Pt[], w0: number, w1: number, s?: Style): this {
    return this.tubes([[center, w0, w1]], s);
  }
  /** 几截管子并成一个形（手掌 + 手指）。 */
  tubes(parts: readonly (readonly [readonly Pt[], number, number])[], s: Style = {}): this {
    const id = ++this.n;
    const k = this.scale();
    const amp = 0.55 * this.rough * (s.rough ?? 1);
    const seed = this.seed * 31 + id * 7;
    const caps = parts.map(([center, w0, w1], j): Cap => {
      const c = center.length < 3 ? densify(center, false, 5) : curvePts(center, false, 5);
      return { c: c.map((q, i) => this.point([q[0] + noise(i / 4, seed + j) * amp, q[1] + noise(i / 4, seed + j + 9) * amp])), w0: w0 * k, w1: w1 * k };
    });
    const pts = caps.flatMap((q) => q.c);
    const ink = s.ink === false ? null : (s.ink ?? INK);
    this.marks.push({ pts, closed: false, fill: s.fill ?? null, ink, width: (s.w ?? this.w) * k, alpha: (s.alpha ?? 1) * this.a, taper: 0, len: caps.reduce((n, q) => n + length(q.c, false), 0) * 1.6, seed, caps });
    return this;
  }
  dot = (x: number, y: number, r: number, fill: string = INK) => this.ellipse(x, y, r, r, { fill, ink: false, rough: 0.3 });
  /** 斜线阴影：几条平行的细线。 */
  hatch(x: number, y: number, w: number, h: number, gap = 7, s: Style = {}): this {
    for (let k = gap; k < w + h; k += gap) {
      const a: Pt = k <= h ? [x, y + k] : [x + k - h, y + h];
      const b: Pt = k <= w ? [x + k, y] : [x + w, y + k - w];
      this.line([a, b], { w: this.w * 0.45, alpha: 0.55, ...s });
    }
    return this;
  }
  text(x: number, y: number, value: string, size: number, color: string = INK, opt: { font?: "hand" | "code"; align?: "left" | "center" } = {}): this {
    const [px, py] = this.point([x, y]);
    const mirrored = this.m[0] * this.m[3] - this.m[1] * this.m[2] < 0;
    const angle = (Math.atan2(this.m[1], this.m[0]) * 180) / Math.PI;
    const k = this.scale();
    this.marks.push({
      pts: [[px, py]], closed: false, fill: color, ink: null, width: 0, alpha: this.a, taper: 0, len: [...value].length * size * 0.8 * k, seed: 0,
      text: { value, size: size * k, font: opt.font ?? "hand", align: opt.align ?? "center", angle: mirrored ? 0 : angle },
    });
    return this;
  }
}

// ---- 墨线：折线 → 有粗细变化的轮廓 ----

/** 一笔墨的轮廓（多边形）。粗细沿长度变，两头按 `taper` 收尖。 */
export function inkOutline(m: Pick<Mark, "pts" | "closed" | "width" | "taper" | "seed">): Pt[] {
  const p = m.closed && m.pts.length > 2 ? [...m.pts, m.pts[0], m.pts[1]] : m.pts;
  const n = p.length;
  const left: Pt[] = [];
  const right: Pt[] = [];
  let run = 0;
  const total = length(p, false) || 1;
  const tip = Math.min(total * 0.35, m.width * 5);
  for (let i = 0; i < n; i++) {
    if (i) run += Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]);
    const a = p[Math.max(0, i - 1)];
    const b = p[Math.min(n - 1, i + 1)];
    const d = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
    let h = (m.width / 2) * (1 + 0.2 * noise(run / (m.width * 9), m.seed + 5));
    if (m.taper > 0 && tip > 0) h *= mix(1, smooth(Math.min(run, total - run) / tip), m.taper);
    const nx = (-(b[1] - a[1]) / d) * h;
    const ny = ((b[0] - a[0]) / d) * h;
    left.push([p[i][0] + nx, p[i][1] + ny]);
    right.push([p[i][0] - nx, p[i][1] - ny]);
  }
  return [...left, ...right.reverse()];
}

/** 圆头管子的外形；`grow` = 每边再胖多少（铺墨那一层）。 */
export function capOutline({ c, w0, w1 }: Cap, grow: number, seed: number): Pt[] {
  const n = c.length;
  if (n < 2) return [];
  const left: Pt[] = [];
  const right: Pt[] = [];
  const half = (i: number) => mix(w0, w1, i / (n - 1)) / 2 + grow * (1 + 0.22 * noise(i / 3, seed + 5));
  const dir = (i: number): Pt => {
    const a = c[Math.max(0, i - 1)];
    const b = c[Math.min(n - 1, i + 1)];
    const d = Math.hypot(b[0] - a[0], b[1] - a[1]) || 1;
    return [(b[0] - a[0]) / d, (b[1] - a[1]) / d];
  };
  for (let i = 0; i < n; i++) {
    const [dx, dy] = dir(i);
    const h = half(i);
    left.push([c[i][0] - dy * h, c[i][1] + dx * h]);
    right.push([c[i][0] + dy * h, c[i][1] - dx * h]);
  }
  const end = (i: number, from: number): Pt[] => {
    const [dx, dy] = dir(i);
    const h = half(i);
    const a0 = Math.atan2(dy, dx) + from;
    return [1, 2, 3, 4, 5].map((k): Pt => [c[i][0] + Math.cos(a0 - (k / 6) * Math.PI) * h, c[i][1] + Math.sin(a0 - (k / 6) * Math.PI) * h]);
  };
  return [...left, ...end(n - 1, Math.PI / 2), ...right.reverse(), ...end(0, -Math.PI / 2)];
}

// ---- 描出来 ----

/** 折线走到长度 `s` 为止的那一截。 */
export function cut(pts: readonly Pt[], closed: boolean, s: number): Pt[] {
  const p = closed ? [...pts, pts[0]] : pts;
  const out: Pt[] = [p[0]];
  let left = s;
  for (let i = 1; i < p.length; i++) {
    const d = Math.hypot(p[i][0] - p[i - 1][0], p[i][1] - p[i - 1][1]);
    if (left >= d) {
      out.push(p[i]);
      left -= d;
      continue;
    }
    if (d > 0) out.push(mixPt(p[i - 1], p[i], left / d));
    break;
  }
  return out;
}

/** 只填色的笔画（没描边）：描的时候不占笔，按这么长算。 */
const FILL_ONLY = 10;
const costOf = (m: Mark) => (m.ink || m.text ? m.len : Math.min(m.len, FILL_ONLY));
export const inkLength = (marks: readonly Mark[]) => marks.reduce((n, m) => n + costOf(m), 0);

/** 画到 `u`（0–1）为止：前面的画完、正在画的画到一半、后面的没有。`tip` = 笔尖。 */
export function reveal(marks: readonly Mark[], u: number): { marks: Mark[]; tip: Pt | null } {
  if (u >= 1) return { marks: marks as Mark[], tip: null };
  const total = inkLength(marks);
  let left = clamp(u) * total;
  const out: Mark[] = [];
  let tip: Pt | null = null;
  // 一笔描完，颜色跟着漫上来，花这么长。
  const flood = Math.max(24, total * 0.05);
  for (const m of marks) {
    const cost = costOf(m);
    if (left <= 0) break;
    if (left >= cost) {
      out.push(m.fill && !m.text ? { ...m, fillAlpha: clamp((left - cost) / flood) } : m);
      left -= cost;
      // 只填色的那一笔不占笔：笔尖停在上一笔收尾的地方。
      if (m.ink && !m.text) tip = m.closed ? m.pts[0] : m.pts[m.pts.length - 1];
      continue;
    }
    if (m.text) {
      const chars = [...m.text.value];
      const k = Math.ceil((left / cost) * chars.length);
      out.push({ ...m, text: { ...m.text, value: chars.slice(0, k).join("") } });
      tip = [m.pts[0][0] + (m.text.align === "center" ? (left / cost - 0.5) * m.len : left), m.pts[0][1]];
    } else if (m.caps) {
      let rest = left / 1.6;
      const caps: Cap[] = [];
      for (const q of m.caps) {
        const l = length(q.c, false);
        if (rest <= 0) break;
        tip ??= q.c[0];
        const c = rest >= l ? q.c : cut(q.c, false, rest);
        caps.push({ c, w0: q.w0, w1: mix(q.w0, q.w1, Math.min(1, rest / (l || 1))) });
        tip = c[c.length - 1];
        rest -= l;
      }
      out.push({ ...m, caps });
    } else if (m.ink) {
      const pts = cut(m.pts, m.closed, left);
      tip = pts[pts.length - 1];
      out.push({ ...m, pts, closed: false, fill: null });
    }
    left = 0;
  }
  return { marks: out, tip: tip ?? marks[0]?.pts[0] ?? null };
}

/** 一串笔画的外框（不算线宽）。 */
export function boundsOf(marks: readonly Mark[]): { x: number; y: number; w: number; h: number } {
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const m of marks) {
    const pad = m.caps ? Math.max(...m.caps.map((q) => Math.max(q.w0, q.w1) / 2)) : 0;
    for (const [x, y] of m.pts) {
      x0 = Math.min(x0, x - pad);
      y0 = Math.min(y0, y - pad);
      x1 = Math.max(x1, x + pad);
      y1 = Math.max(y1, y + pad);
    }
  }
  return Number.isFinite(x0) ? { x: x0, y: y0, w: x1 - x0, h: y1 - y0 } : { x: 0, y: 0, w: 0, h: 0 };
}

/** 整体平移 / 缩放 / 旋转（绕原点；先缩放再旋转再平移）。 */
export function transform(marks: readonly Mark[], t: { x?: number; y?: number; sx?: number; sy?: number; rot?: number; alpha?: number }): Mark[] {
  const { x = 0, y = 0, sx = 1, sy = sx, rot = 0, alpha = 1 } = t;
  const r = (rot * Math.PI) / 180;
  const [c, s] = [Math.cos(r), Math.sin(r)];
  const k = Math.sqrt(Math.abs(sx * sy));
  const move = ([px, py]: Pt): Pt => {
    const [a, b] = [px * sx, py * sy];
    return [x + a * c - b * s, y + a * s + b * c];
  };
  return marks.map((m) => ({
    ...m,
    pts: m.pts.map(move),
    ...(m.caps ? { caps: m.caps.map((q) => ({ c: q.c.map(move), w0: q.w0 * k, w1: q.w1 * k })) } : {}),
    width: m.width * k,
    len: m.len * k,
    alpha: m.alpha * alpha,
    ...(m.text ? { text: { ...m.text, size: m.text.size * k, angle: m.text.angle + rot } } : {}),
  }));
}

// ---- 出图 ----

/** 画到 canvas 2D 上要的那几个方法（测试里能换成假的）。 */
export interface Ctx2D {
  save(): void;
  restore(): void;
  beginPath(): void;
  moveTo(x: number, y: number): void;
  lineTo(x: number, y: number): void;
  closePath(): void;
  fill(): void;
  fillText(text: string, x: number, y: number): void;
  translate(x: number, y: number): void;
  rotate(a: number): void;
  globalAlpha: number;
  fillStyle: unknown;
  font: string;
  textAlign: CanvasTextAlignLike;
  textBaseline: CanvasTextBaselineLike;
  /** 只有描边圈（`halo`）用得到。 */
  stroke?(): void;
  strokeStyle?: unknown;
  lineWidth?: number;
  lineJoin?: unknown;
}
type CanvasTextAlignLike = "left" | "center" | "right" | "start" | "end";
type CanvasTextBaselineLike = "middle" | "top" | "bottom" | "alphabetic" | "hanging" | "ideographic";

export interface PaintOptions {
  /** 换颜色（深色主题）。 */
  color?: (hex: string) => string;
  /** 贴纸边：整个人外面一圈浅色，深色背景上轮廓才看得清。`w` 是画面坐标里的宽。 */
  halo?: { color: string; w: number };
  /** 手写体 / 等宽体的字体名。 */
  fonts?: { hand: string; code: string };
}
const FONTS = { hand: 'Excalifont, Xiaolai, "HanziPen SC", "Hannotate SC", "Kaiti SC", cursive', code: '"Comic Shanns", Menlo, monospace' };

export function paint(ctx: Ctx2D, marks: readonly Mark[], opt: PaintOptions = {}): void {
  const color = opt.color ?? ((h: string) => h);
  const base = ctx.globalAlpha;
  const trace = (p: readonly Pt[]) => {
    ctx.beginPath();
    p.forEach(([x, y], i) => (i ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
    ctx.closePath();
  };
  if (opt.halo) {
    const { w } = opt.halo;
    ctx.globalAlpha = base;
    ctx.fillStyle = opt.halo.color;
    ctx.strokeStyle = opt.halo.color;
    ctx.lineJoin = "round";
    for (const m of solid(marks)) {
      if (m.caps) {
        for (const q of m.caps) if (q.c.length > 1) {
          trace(capOutline(q, m.width / 2 + w, m.seed));
          ctx.fill();
        }
      } else if (m.fill && m.pts.length > 2) {
        trace(m.pts);
        ctx.lineWidth = m.width + w * 2;
        ctx.stroke?.();
      } else if (m.ink && m.width > 0) {
        trace(inkOutline({ ...m, width: m.width + w * 2 }));
        ctx.fill();
      }
    }
  }
  for (const m of marks) {
    if (m.alpha <= 0) continue;
    if (m.text) {
      ctx.save();
      ctx.globalAlpha = base * m.alpha;
      ctx.fillStyle = color(m.fill ?? INK);
      ctx.translate(m.pts[0][0], m.pts[0][1]);
      ctx.rotate((m.text.angle * Math.PI) / 180);
      ctx.font = `${m.text.size}px ${(opt.fonts ?? FONTS)[m.text.font]}`;
      ctx.textAlign = m.text.align;
      ctx.textBaseline = "middle";
      ctx.fillText(m.text.value, 0, 0);
      ctx.restore();
      continue;
    }
    if (m.caps) {
      ctx.globalAlpha = base * m.alpha;
      for (const [hex, grow] of [[m.ink, m.width / 2], [m.fill, m.ink ? -m.width / 2 : 0]] as const) {
        if (!hex) continue;
        ctx.fillStyle = color(hex);
        for (const q of m.caps) {
          if (q.c.length < 2) continue;
          trace(capOutline(q, grow, m.seed));
          ctx.fill();
        }
      }
      continue;
    }
    if (m.fill && m.pts.length > 2) {
      ctx.globalAlpha = base * m.alpha * (m.fillAlpha ?? 1);
      ctx.fillStyle = color(m.fill);
      trace(m.pts);
      ctx.fill();
    }
    if (m.ink && m.width > 0) {
      ctx.globalAlpha = base * m.alpha;
      ctx.fillStyle = color(m.ink);
      trace(inkOutline(m));
      ctx.fill();
    }
  }
  ctx.globalAlpha = base;
}

/** 算轮廓的笔画：影子、光晕、字不算。 */
const solid = (marks: readonly Mark[]) => marks.filter((m) => !m.text && m.alpha > 0.6 && (m.ink || (m.fillAlpha ?? 1) > 0.95));

const f = (n: number) => {
  const s = n.toFixed(1);
  return s.endsWith(".0") ? s.slice(0, -2) : s;
};
const pathD = (p: readonly Pt[]) => `M${p.map(([x, y]) => `${f(x)} ${f(y)}`).join("L")}Z`;
const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

/** 笔画 → SVG 片段（不带 `<svg>`）。 */
export function toSvg(marks: readonly Mark[], opt: PaintOptions = {}): string {
  const color = opt.color ?? ((h: string) => h);
  let out = "";
  if (opt.halo) {
    // 和 paint 里那一圈一样：轮廓胖一圈，垫在最底下。
    const { w } = opt.halo;
    let d = "";
    for (const m of solid(marks)) {
      if (m.caps) d += m.caps.filter((q) => q.c.length > 1).map((q) => pathD(capOutline(q, m.width / 2 + w, m.seed))).join("");
      else if (m.fill && m.pts.length > 2) out += `<path d="${pathD(m.pts)}" fill="${opt.halo.color}" stroke="${opt.halo.color}" stroke-width="${f(m.width + w * 2)}" stroke-linejoin="round"/>`;
      else if (m.ink && m.width > 0) d += pathD(inkOutline({ ...m, width: m.width + w * 2 }));
    }
    if (d) out += `<path d="${d}" fill="${opt.halo.color}"/>`;
  }
  for (const m of marks) {
    if (m.alpha <= 0) continue;
    if (m.text) {
      const [x, y] = m.pts[0];
      out += `<text x="${f(x)}" y="${f(y)}" font-size="${f(m.text.size)}" fill="${color(m.fill ?? INK)}"${m.alpha < 1 ? ` opacity="${m.alpha.toFixed(2)}"` : ""} text-anchor="${m.text.align === "center" ? "middle" : "start"}" dominant-baseline="central" font-family="${esc((opt.fonts ?? FONTS)[m.text.font])}"${m.text.angle ? ` transform="rotate(${f(m.text.angle)} ${f(x)} ${f(y)})"` : ""}>${esc(m.text.value)}</text>`;
      continue;
    }
    if (m.caps) {
      for (const [hex, grow] of [[m.ink, m.width / 2], [m.fill, m.ink ? -m.width / 2 : 0]] as const) {
        const d = hex ? m.caps.filter((q) => q.c.length > 1).map((q) => pathD(capOutline(q, grow, m.seed))).join("") : "";
        if (d) out += `<path d="${d}" fill="${color(hex!)}"${m.alpha < 1 ? ` opacity="${m.alpha.toFixed(2)}"` : ""}/>`;
      }
      continue;
    }
    const a = m.alpha * (m.fillAlpha ?? 1);
    if (m.fill && m.pts.length > 2) out += `<path d="${pathD(m.pts)}" fill="${color(m.fill)}"${a < 1 ? ` opacity="${a.toFixed(2)}"` : ""}/>`;
    if (m.ink && m.width > 0) out += `<path d="${pathD(inkOutline(m))}" fill="${color(m.ink)}"${m.alpha < 1 ? ` opacity="${m.alpha.toFixed(2)}"` : ""}/>`;
  }
  return out;
}

/** 整张独立的 SVG 文档（画板上静止的那一份、导出用）。 */
export function svgDoc(marks: readonly Mark[], box: { x: number; y: number; w: number; h: number }, opt: PaintOptions & { /** 固有分辨率是坐标的几倍（当图片用时放大不糊）。 */ scale?: number } = {}): string {
  const k = opt.scale ?? 1;
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${f(box.x)} ${f(box.y)} ${f(box.w)} ${f(box.h)}" width="${f(box.w * k)}" height="${f(box.h * k)}">${toSvg(marks, opt)}</svg>`;
}
