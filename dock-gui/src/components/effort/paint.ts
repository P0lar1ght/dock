// 推理强度滑杆的两幅画：小窗里的星河（river）、沿输入框边走的光（aura）。
// canvas 不认 CSS 变量和 light-dark()，深浅色由调用方传进来。

import { clamp, mix, smooth, type Slide } from "./slide";

type Ctx = CanvasRenderingContext2D;
type Pt = [number, number];
const TAU = Math.PI * 2;

// ---- 颜色：在 OKLab 里过渡，中间不发灰 ----

const linear = (v: number) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
const gamma = (v: number) => (v <= 0.0031308 ? 12.92 * v : 1.055 * v ** (1 / 2.4) - 0.055);

type Lab = [number, number, number];

function toLab(hex: string): Lab {
  const [r, g, b] = [1, 3, 5].map((i) => linear(parseInt(hex.slice(i, i + 2), 16) / 255));
  const l = Math.cbrt(0.4122 * r + 0.5363 * g + 0.0514 * b);
  const m = Math.cbrt(0.2119 * r + 0.6807 * g + 0.1074 * b);
  const s = Math.cbrt(0.0883 * r + 0.2817 * g + 0.63 * b);
  return [0.2105 * l + 0.7936 * m - 0.0041 * s, 1.978 * l - 2.4286 * m + 0.4506 * s, 0.0259 * l + 0.7828 * m - 0.8087 * s];
}

/** 热度 → 颜色：灰蓝、青、蓝、靛、紫、玫红；超过 1（极致）往金色走。 */
const RAMP: [number, Lab][] = (
  [
    [0, "#8b97a8"],
    [0.22, "#35c2e0"],
    [0.42, "#0a84ff"],
    [0.62, "#5e5ce6"],
    [0.82, "#bf4bf2"],
    [1, "#ff4f7b"],
    [1.15, "#ffa02e"],
  ] as [number, string][]
).map(([at, hex]) => [at, toLab(hex)]);

/** 算过的颜色记着（热度按 1/400 取整）：一帧要用上千次。 */
const mixed = new Map<number, string>();

export function tone(heat: number, alpha = 1): string {
  const key = Math.round(heat * 400);
  let rgb = mixed.get(key);
  if (!rgb) mixed.set(key, (rgb = blend(heat)));
  return `rgba(${rgb},${alpha})`;
}

function blend(heat: number): string {
  let i = 1;
  while (i < RAMP.length - 1 && heat > RAMP[i][0]) i++;
  const [from, a] = RAMP[i - 1];
  const [to, b] = RAMP[i];
  const u = clamp((heat - from) / (to - from));
  const [L, p, q] = [0, 1, 2].map((k) => mix(a[k], b[k], u));
  const l = (L + 0.3963 * p + 0.2158 * q) ** 3;
  const m = (L - 0.1056 * p - 0.0639 * q) ** 3;
  const s = (L - 0.0895 * p - 1.2915 * q) ** 3;
  const byte = (v: number) => Math.round(clamp(gamma(clamp(v))) * 255);
  const r = byte(4.0767 * l - 3.3077 * m + 0.231 * s);
  const g = byte(-1.2685 * l + 2.6098 * m - 0.3413 * s);
  const bl = byte(-0.0042 * l - 0.7034 * m + 1.7076 * s);
  return `${r},${g},${bl}`;
}

/** 比现在热一点（或冷一点）的颜色。金色只留给「极致」：别的档位最热到玫红。 */
export const nudge = (heat: number, by: number) => clamp(heat + by, 0, Math.max(1, heat));

// ---- 小工具 ----

const pill = (x: Ctx, left: number, top: number, w: number, h: number, r = h / 2) => {
  x.beginPath();
  x.roundRect(left, top, w, h, r);
};

/** 第 i 颗星的第 k 个随机数：固定的，每帧都一样。 */
const seeds = new Map<number, number[]>();
function rnd(i: number, k: number): number {
  let row = seeds.get(i);
  if (!row) {
    row = Array.from({ length: 6 }, (_, j) => {
      const v = Math.sin(i * 127.1 + j * 311.7) * 43758.5453;
      return v - Math.floor(v);
    });
    seeds.set(i, row);
  }
  return row[k];
}

// ---- 星河 ----

export interface RiverFrame {
  w: number;
  h: number;
  /** 两头各留多少，滑块圆心不出胶囊。 */
  pad: number;
  /** 0 = 只是一扇小窗（没有滑块）；1 = 整条滑杆。 */
  open: number;
  /** 星星累计飞了多远。 */
  run: number;
  t: number;
  dark: boolean;
  /** 默认是哪一格：那一格画个小圈。 */
  home: number;
}

/** 胶囊里的太空：`edge` 是亮到哪，`heat` 是多热。 */
function space(x: Ctx, s: Slide, f: RiverFrame, edge: number, heat: number) {
  const { w, h, t, open } = f;
  const night = x.createLinearGradient(0, 0, w, 0);
  night.addColorStop(0, "#0a1024");
  night.addColorStop(1, "#1a0f2e");
  x.fillStyle = night;
  x.fillRect(-20, -20, w + 40, h + 40);
  x.globalCompositeOperation = "lighter";

  // 几团慢慢飘的云
  for (let i = 0; i < 5; i++) {
    const cx = Math.min(edge, w) * (0.12 + 0.2 * i) + Math.sin(t * 0.5 + i * 2) * 12;
    const cy = h / 2 + Math.cos(t * 0.6 + i * 1.7) * 10;
    const r = 26 + 40 * heat;
    const c = nudge(heat, i * 0.06 - 0.18);
    const cloud = x.createRadialGradient(cx, cy, 0, cx, cy, r);
    cloud.addColorStop(0, tone(c, 0.12 + 0.34 * heat));
    cloud.addColorStop(1, tone(c, 0));
    x.fillStyle = cloud;
    x.fillRect(cx - r, cy - r, r * 2, r * 2);
  }

  // 滑块拖着的光
  if (edge > 1 && open > 0) {
    const beam = x.createLinearGradient(Math.max(0, edge - 60 - 190 * heat), 0, edge, 0);
    beam.addColorStop(0, tone(heat, 0));
    beam.addColorStop(1, tone(heat, (0.25 + 0.5 * heat) * open));
    x.fillStyle = beam;
    const half = 1.5 + h * 0.18 * heat * heat;
    x.fillRect(0, h / 2 - half, Math.min(edge, w), half * 2);
  }

  // 星星：越热越多、拖尾越长；滑块右边那段是暗的
  const near: Pt[] = [];
  x.lineCap = "round";
  for (let i = 0, n = Math.round(40 + w * 0.46); i < n; i++) {
    const z = 0.25 + rnd(i, 2) * 0.95;
    const sx = ((rnd(i, 0) * 364 + f.run * z) % (w + 40)) - 20;
    const sy = 2 + rnd(i, 1) * (h - 4) + Math.sin(t * 0.8 + i) * 1.6;
    const lit = clamp((edge - sx) / 26 + 0.4);
    if (rnd(i, 4) > 0.28 + heat * 0.8 && lit > 0.1) continue;
    const alpha = mix(0.2, 0.95, clamp(lit * z)) * (0.6 + 0.4 * Math.sin(t * (2 + rnd(i, 3) * 4) + i));
    x.strokeStyle = lit > 0.3 ? tone(nudge(heat, (rnd(i, 5) - 0.6) * 0.4), alpha) : `rgba(190,200,230,${alpha})`;
    x.lineWidth = z * (lit > 0.3 ? 1.7 : 1.1);
    x.beginPath();
    x.moveTo(sx, sy);
    x.lineTo(sx - (1 + 46 * heat ** 3) * z * lit, sy);
    x.stroke();
    if (z > 0.75 && lit > 0.6) {
      x.fillStyle = `rgba(255,255,255,${alpha})`;
      x.beginPath();
      x.arc(sx, sy, 0.9 * z, 0, TAU);
      x.fill();
      if (near.length < 46) near.push([sx, sy]);
    }
  }

  // 「高」往上：近的星连成网；到顶时让位给拖尾
  const web = clamp((heat - 0.5) / 0.3) * (1 - 0.55 * clamp((heat - 0.88) / 0.12));
  for (let i = 0; web > 0 && i < near.length; i++)
    for (let j = i + 1; j < near.length; j++) {
      const d = Math.hypot(near[i][0] - near[j][0], (near[i][1] - near[j][1]) * 1.2);
      if (d >= 44) continue;
      x.strokeStyle = tone(nudge(heat, 0.08), (1 - d / 44) * 0.6 * web);
      x.lineWidth = 0.7;
      x.beginPath();
      x.moveTo(...near[i]);
      x.lineTo(...near[j]);
      x.stroke();
    }
  x.globalCompositeOperation = "source-over";

  // 每一格一个点
  if (open <= 0.4) return;
  for (let i = 0; i <= s.last; i++) {
    const at = stopX(s, f, i);
    if (Math.abs(at - edge) < h * 0.4 - 2) continue;
    x.fillStyle = `rgba(255,255,255,${(at < edge ? 0.85 : 0.36) * open})`;
    x.beginPath();
    x.arc(at, h / 2, 2, 0, TAU);
    x.fill();
    if (i !== f.home) continue;
    x.strokeStyle = `rgba(255,255,255,${0.4 * open})`;
    x.lineWidth = 1;
    x.beginPath();
    x.arc(at, h / 2, 5, 0, TAU);
    x.stroke();
  }
}

const stopX = (s: Slide, f: RiverFrame, v: number) => (s.last ? f.pad + (v / s.last) * (f.w - f.pad * 2) : f.w / 2);

/** 画在 (0,0)-(w,h)。小窗状态整扇都亮着，展开后只亮到滑块。 */
export function river(x: Ctx, s: Slide, f: RiverFrame) {
  const { w, h, open, t } = f;
  const heat = s.heat;
  const X = mix(w + 30, stopX(s, f, s.v), smooth(clamp(open)));

  x.save();
  x.shadowColor = tone(heat, (0.22 + 0.5 * heat) * mix(0.45, 1, open));
  x.shadowBlur = (10 + 24 * heat) * 2;
  x.fillStyle = "#0a1024";
  pill(x, 0, 0, w, h);
  x.fill();
  x.restore();

  x.save();
  pill(x, 0, 0, w, h);
  x.clip();
  space(x, s, f, X, heat);
  // 小窗里要写档位名：中间垫暗一点
  if (open < 0.95) {
    const shade = x.createRadialGradient(w / 2, h / 2, 4, w / 2, h / 2, 32);
    const ink = [mix(10, 58, clamp(heat)), mix(10, 6, clamp(heat)), mix(30, 52, clamp(heat))].map(Math.round).join(",");
    shade.addColorStop(0, `rgba(${ink},${0.66 * (1 - open)})`);
    shade.addColorStop(1, `rgba(${ink},0)`);
    x.fillStyle = shade;
    x.fillRect(0, 0, w, h);
  }
  x.restore();
  x.strokeStyle = "rgba(255,255,255,.16)";
  x.lineWidth = 1;
  pill(x, 0.5, 0.5, w - 1, h - 1);
  x.stroke();
  if (open < 0.05) return;

  lens(x, s, f, X, heat);
  burst(x, f, X, h * 0.4, t - s.top);
}

/** 滑块是一颗透镜：底下的星空放大，边上带一圈色散。快的时候被拉扁，换格时弹一下。 */
function lens(x: Ctx, s: Slide, f: RiverFrame, X: number, heat: number) {
  const { h, open, t } = f;
  const r = h * 0.4;
  const flat = clamp(Math.abs(s.vel) * 0.035, 0, 0.24);
  const since = t - s.hit;
  const pop = (1 + 0.12 * Math.exp(-since * 9) * Math.cos(since * 26)) * smooth(clamp(open));
  const disc = () => {
    x.beginPath();
    x.arc(0, 0, r, 0, TAU);
  };
  x.save();
  x.globalAlpha = clamp(open);
  x.translate(X, h / 2);
  x.scale((1 + flat) * pop, (1 - flat * 0.7) * pop);

  x.save();
  x.shadowColor = "rgba(0,0,0,.5)";
  x.shadowBlur = 14;
  x.shadowOffsetY = 3;
  x.fillStyle = "#1a2040";
  disc();
  x.fill();
  x.restore();

  x.save();
  disc();
  x.clip();
  x.scale(1.75, 1.75);
  x.translate(-X, -h / 2);
  space(x, s, f, X + 14, nudge(heat, 0.05));
  x.restore();

  const core = x.createRadialGradient(0, 0, 0, 0, 0, r);
  core.addColorStop(0, `rgba(255,255,255,${clamp(0.12 + 0.75 * heat * heat)})`);
  core.addColorStop(0.35, tone(heat, 0.3 + 0.35 * heat));
  core.addColorStop(1, tone(heat, 0));
  x.globalCompositeOperation = "lighter";
  x.fillStyle = core;
  disc();
  x.fill();
  x.globalCompositeOperation = "source-over";

  x.lineWidth = 1.4;
  x.strokeStyle = "rgba(120,230,255,.75)";
  x.beginPath();
  x.arc(-0.7, 0, r - 0.6, 2.2, 4.4);
  x.stroke();
  x.strokeStyle = "rgba(255,120,200,.75)";
  x.beginPath();
  x.arc(0.7, 0, r - 0.6, -0.95, 1.2);
  x.stroke();
  x.strokeStyle = "rgba(255,255,255,.95)";
  x.lineWidth = 1.7;
  disc();
  x.stroke();

  const shine = x.createLinearGradient(0, -r, 0, 0);
  shine.addColorStop(0, "rgba(255,255,255,.6)");
  shine.addColorStop(1, "rgba(255,255,255,0)");
  x.fillStyle = shine;
  x.beginPath();
  x.ellipse(0, -r * 0.5, r * 0.66, r * 0.34, 0, 0, TAU);
  x.fill();
  x.restore();
}

/** 推到头那一下：一圈光点炸开。`since` 是到顶之后过了几秒。 */
function burst(x: Ctx, f: RiverFrame, X: number, r: number, since: number) {
  const u = since / 0.9;
  if (u <= 0 || u >= 1) return;
  const out = 1 - (1 - u) ** 3;
  x.save();
  x.globalCompositeOperation = f.dark ? "lighter" : "source-over";
  for (let i = 0; i < 34; i++) {
    const a = rnd(i, 0) * TAU;
    const d = r + (24 + 46 * rnd(i, 1)) * out;
    x.fillStyle = tone(0.7 + rnd(i, 2) * 0.3, (1 - u) ** 1.4);
    x.beginPath();
    x.arc(X + Math.cos(a) * d, f.h / 2 + Math.sin(a) * d * 0.8, 1 + 2 * rnd(i, 3) * (1 - u), 0, TAU);
    x.fill();
  }
  x.strokeStyle = tone(1, (1 - u) * 0.7);
  x.lineWidth = 3 * (1 - u);
  x.beginPath();
  x.arc(X, f.h / 2, r + 50 * out, 0, TAU);
  x.stroke();
  x.restore();
}

// ---- 输入框的光 ----

/** 输入框边线上的一圈点，从右下角（发送键那边）数起。大小变了才重算。 */
export interface Rim {
  w: number;
  h: number;
  r: number;
  points: Pt[];
  /** 每个点离发送键多远（点数，两个方向取近的）。 */
  far: number[];
  /** 每个点在圆锥渐变上的角度（0–1），和按角度排好的取样点。 */
  angle: number[];
  order: number[];
}

const START = 7;

export function rimOf(w: number, h: number, r: number): Rim {
  const points: Pt[] = [];
  const corner = (cx: number, cy: number, from: number) => {
    for (let i = 0; i <= 14; i++) {
      const a = from + (i / 14) * (Math.PI / 2);
      points.push([cx + Math.cos(a) * r, cy + Math.sin(a) * r]);
    }
  };
  const side = (a: Pt, b: Pt) => {
    const n = Math.ceil(Math.hypot(b[0] - a[0], b[1] - a[1]) / 5);
    for (let i = 1; i < n; i++) points.push([mix(a[0], b[0], i / n), mix(a[1], b[1], i / n)]);
  };
  corner(w - r, h - r, 0);
  side([w - r, h], [r, h]);
  corner(r, h - r, Math.PI / 2);
  side([0, h - r], [0, r]);
  corner(r, r, Math.PI);
  side([r, 0], [w - r, 0]);
  corner(w - r, r, Math.PI * 1.5);
  side([w, r], [w, h - r]);
  const n = points.length;
  const angle = points.map((p) => (Math.atan2(p[1] - h / 2, p[0] - w / 2) / TAU + 1) % 1);
  return {
    w,
    h,
    r,
    points,
    angle,
    far: points.map((_, i) => Math.min((i - START + n) % n, (START - i + n) % n)),
    order: points
      .map((_, i) => i)
      .filter((i) => i % 3 === 0)
      .sort((a, b) => angle[a] - angle[b]),
  };
}

export interface AuraFrame {
  t: number;
  /** 0–1：总亮度。 */
  power: number;
  /** 0–1：飞出去的光点。收起后留在边上的余光不带光点。 */
  dots: number;
  dark: boolean;
}

/**
 * 光从发送键出发，沿边框往两头走，在对角碰头。两层都画在 (0,0)-(w,h) 四周，画布外面要留边。
 *
 * `soft` 是柔光：只描一遍，由 CSS 的 blur 糊开（叠很多层淡描边会出细网格，也更费）；
 * `crisp` 是边线和飞出去的光点。
 */
export function aura(soft: Ctx, crisp: Ctx, rim: Rim, heat: number, { t, power, dots, dark }: AuraFrame) {
  const { w, h, r, points, far, angle, order } = rim;
  const n = points.length;
  const reach = clamp((heat - 0.02) / 0.96);
  const half = (n / 2) * reach;
  const full = clamp((heat - 0.9) / 0.1);

  // 亮度沿边起伏往前走，颜色也在档位色附近来回。先算好每个取样点，几道描边共用。
  const samples = order.map((i) => {
    const d = far[i];
    const fade = smooth(clamp((half - d) / 46 + full * 2));
    return {
      at: angle[i],
      light: fade * (0.6 + 0.4 * Math.sin(d * 0.11 - t * (3 + 7 * heat))) * power,
      hue: nudge(heat, 0.08 - 0.34 * heat * (1 - Math.sin(d * 0.045 - t * 1.6))),
    };
  });
  const ring = (x: Ctx, width: number, alpha: number, white = false) => {
    const paint = x.createConicGradient(0, w / 2, h / 2);
    const color = (s: (typeof samples)[number]) =>
      white ? `rgba(255,255,255,${alpha * s.light})` : tone(s.hue, clamp(alpha * s.light * (0.4 + 0.7 * heat)));
    // 首尾接上：0 和 1 是同一个方向。
    paint.addColorStop(0, color(samples[0]));
    for (const s of samples) paint.addColorStop(s.at, color(s));
    paint.addColorStop(1, color(samples[0]));
    x.lineWidth = width;
    x.strokeStyle = paint;
    pill(x, 0, 0, w, h, r);
    x.stroke();
  };

  // 柔光：里面从发送键那角漫开的一层淡色，加边上一道宽的
  soft.save();
  pill(soft, 0, 0, w, h, r);
  soft.clip();
  const wash = soft.createRadialGradient(w - 34, h - 30, 0, w - 34, h - 30, 90 + w * 0.85 * reach);
  wash.addColorStop(0, tone(heat, (0.2 + 0.12 * heat) * power));
  wash.addColorStop(0.5, tone(nudge(heat, -0.15), (0.07 + 0.07 * heat) * power));
  wash.addColorStop(1, tone(heat, 0));
  soft.fillStyle = wash;
  soft.fillRect(0, 0, w, h);
  soft.restore();
  ring(soft, 6 + 14 * heat, 0.95);

  crisp.save();
  if (dark) crisp.globalCompositeOperation = "lighter";
  ring(crisp, 8, 0.12);
  ring(crisp, 4.5, 0.2);
  ring(crisp, 2.4, 0.95);
  ring(crisp, 1.1, dark ? 0.95 : 0.8, true);
  for (let i = 0; dots > 0.01 && i < 4 + 20 * heat; i++) {
    const span = Math.max(1, half);
    const d = (t * (14 + 60 * heat) * (0.6 + rnd(i, 0)) + rnd(i, 1) * n) % span;
    const [px, py] = points[Math.floor((START + (i % 2 ? 1 : -1) * d + n * 4) % n)];
    const off = Math.sin((d / span) * Math.PI) * (4 + 18 * heat * rnd(i, 2));
    const nx = px <= 1 ? -1 : px >= w - 1 ? 1 : 0;
    const ny = py <= 1 ? -1 : py >= h - 1 ? 1 : 0;
    crisp.fillStyle = tone(nudge(heat, 0.1), clamp(0.8 * heat * power * dots));
    crisp.beginPath();
    crisp.arc(px + nx * off, py + ny * off, 0.8 + 1.4 * rnd(i, 3), 0, TAU);
    crisp.fill();
  }
  crisp.restore();
}
