// 函数图像在界面里重算：参数 p 动的时候逐帧按函数求值（直接在两条曲线的点之间插值，sin(x+p) 会先压平再翻过来，
// 不是平移）。语法与服务器 `src/canvas/expr.rs` 一致；改写自 Drawcast 的 src/shared/expr.ts（MIT，Copyright (c) 2026 Jude Gao）。

type Fn = (x: number, p: number) => number;

const FUNCTIONS: Record<string, (v: number) => number> = {
  sin: Math.sin, cos: Math.cos, tan: Math.tan, asin: Math.asin, acos: Math.acos, atan: Math.atan,
  sinh: Math.sinh, cosh: Math.cosh, tanh: Math.tanh, exp: Math.exp, ln: Math.log, log: Math.log10, log2: Math.log2,
  sqrt: Math.sqrt, abs: Math.abs, floor: Math.floor, ceil: Math.ceil, round: Math.round, sign: Math.sign,
  sigmoid: (v) => 1 / (1 + Math.exp(-v)), relu: (v) => Math.max(0, v),
};

export function parseFunction(source: string): Fn {
  const tokens = source.match(/(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[a-z_][a-z_0-9]*|\*\*|[-+*/^(),]|\S/gi) ?? [];
  let i = 0;
  const peek = () => tokens[i];
  const take = (t: string) => (peek() === t ? (i++, true) : false);
  const fail = (what: string): never => {
    throw new Error(`${what}: ${source}`);
  };
  const sum = (): Fn => {
    let left = product();
    for (let op; (op = peek()) === "+" || op === "-"; ) {
      i++;
      const a = left;
      const b = product();
      left = op === "+" ? (x, p) => a(x, p) + b(x, p) : (x, p) => a(x, p) - b(x, p);
    }
    return left;
  };
  const product = (): Fn => {
    let left = unary();
    for (;;) {
      const op = peek();
      if (op === "*" || op === "/") i++;
      else if (op === undefined || !/^[\d.a-z_(]/i.test(op)) break;
      const a = left;
      const b = unary();
      left = op === "/" ? (x, p) => a(x, p) / b(x, p) : (x, p) => a(x, p) * b(x, p);
    }
    return left;
  };
  const unary = (): Fn => {
    if (take("-")) {
      const a = unary();
      return (x, p) => -a(x, p);
    }
    if (take("+")) return unary();
    return power();
  };
  const power = (): Fn => {
    const base = atom();
    if (take("^") || take("**")) {
      const e = unary();
      return (x, p) => base(x, p) ** e(x, p);
    }
    return base;
  };
  const atom = (): Fn => {
    const t = peek();
    if (t === undefined) return fail("unexpected end");
    if (take("(")) {
      const inner = sum();
      if (!take(")")) fail("missing )");
      return inner;
    }
    if (/^[\d.]/.test(t)) {
      i++;
      const n = Number(t);
      return () => n;
    }
    if (/^[a-z_]/i.test(t)) {
      i++;
      const name = t.toLowerCase();
      if (name === "x") return (x) => x;
      if (name === "p") return (_x, p) => p;
      if (name === "pi") return () => Math.PI;
      if (name === "e") return () => Math.E;
      const f = FUNCTIONS[name];
      if (!f || !take("(")) return fail(`unknown ${t}`);
      const arg = sum();
      if (!take(")")) fail("missing )");
      return (x, p) => f(arg(x, p));
    }
    return fail(`unexpected ${t}`);
  };
  const fn = sum();
  if (i < tokens.length) fail("trailing input");
  return fn;
}

export interface PlotMeta {
  fn: string;
  p?: number;
  domain: [number, number];
  range?: [number, number];
  box: { x: number; y: number; width: number; height: number };
  samples?: number;
}

const cache = new Map<string, Fn | null>();

/**
 * 参数为 `p` 时曲线的画布坐标点（只取第一段：与服务器给主元素的那段一致）。
 * 解析不了、没有可画的点返回 `null`。
 */
export function plotPoints(meta: PlotMeta, p: number): { x: number; y: number }[] | null {
  let fn = cache.get(meta.fn);
  if (fn === undefined) {
    try {
      fn = parseFunction(meta.fn);
    } catch {
      fn = null;
    }
    cache.set(meta.fn, fn);
  }
  if (!fn) return null;
  const n = Math.max(2, meta.samples ?? 96);
  const [d0, d1] = meta.domain;
  const xs = Array.from({ length: n + 1 }, (_, k) => d0 + ((d1 - d0) * k) / n);
  const ys = xs.map((x) => fn!(x, p));
  let [lo, hi] = meta.range ?? [Math.min(...ys.filter(Number.isFinite)), Math.max(...ys.filter(Number.isFinite))];
  if (!Number.isFinite(lo) || !Number.isFinite(hi)) [lo, hi] = [0, 1];
  const span = hi - lo || 1;
  const out: { x: number; y: number }[] = [];
  for (let k = 0; k < xs.length; k++) {
    const y = ys[k];
    const inside = Number.isFinite(y) && y >= lo - span * 1e-9 && y <= hi + span * 1e-9;
    if (!inside) {
      if (out.length > 1) break;
      out.length = 0;
      continue;
    }
    out.push({
      x: meta.box.x + ((xs[k] - d0) / (d1 - d0)) * meta.box.width,
      y: meta.box.y + meta.box.height - ((y - lo) / span) * meta.box.height,
    });
  }
  return out.length > 1 ? out : null;
}
