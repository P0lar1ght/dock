// 1D 舞台里用 React 画的小件：状态记号、会抖的框、笔尖、一笔笔写出来的字、一段演完就停的动画。

import { useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { CARD_BG, INK, TONES, ex } from "../theme";
import { reducedMotion } from "../pen";
import { BOIL_FPS, BOIL_SEEDS, boxPath, ring, wobble } from "./ink";

/** 铅笔：笔尖在原点，笔身朝右上。 */
const PENCIL = `<g stroke="${INK}" stroke-width="1.3" stroke-linejoin="round" transform="rotate(-45)"><path d="M0 0 L7 -3.4 L7 3.4 Z" fill="${ex("#ffe8cc")}"/><path d="M0 0 L2.6 -1.3 L2.6 1.3 Z" fill="${INK}"/><path d="M7 -3.4 L27 -3.6 L27 3.6 L7 3.4 Z" fill="${ex("#ffd43b")}"/><path d="M27 -3.6 L32 -3.4 Q34 0 32 3.4 L27 3.6 Z" fill="${ex("#ffa8a8")}"/></g>`;

// ---- 抖动的拍子：全局一个，没人看就停 ----

let beat = 1;
let timer = 0;
const watching = new Set<() => void>();
const onBeat = (fn: () => void) => {
  watching.add(fn);
  timer ||= window.setInterval(() => {
    beat = (beat % BOIL_SEEDS) + 1;
    for (const f of watching) f();
  }, 1000 / BOIL_FPS);
  return () => {
    watching.delete(fn);
    if (watching.size) return;
    window.clearInterval(timer);
    timer = 0;
  };
};
const never = () => () => {};
/** 在做的东西每拍换一个 seed（1–5）；停下来是 0。 */
export function useBoil(active: boolean): number {
  const on = active && !reducedMotion();
  return useSyncExternalStore(on ? onBeat : never, () => (on ? beat : 0));
}

// ---- 动作行最前面的记号 ----

export type GlyphState = "run" | "ask" | "ok" | "bad" | "off";
/** 在跑一个蓝圈（抖）、等你一个橙圈、做完打勾、没成画叉、停下 / 不让做一道横。`draw` = 当场画出来。 */
export function Glyph({ state, draw }: { state: GlyphState; draw: boolean }) {
  const boil = useBoil(state === "run" || state === "ask");
  const pen = { fill: "none", strokeLinecap: "round", strokeLinejoin: "round", pathLength: 1, className: draw ? "od-draw" : undefined } as const;
  return (
    <svg aria-hidden width={20} height={20} viewBox="0 0 20 20" className="shrink-0 overflow-visible">
      {state === "run" && <path d={ring(10, 10, 7, boil + 1, 1.5)} stroke={TONES.running.stroke} strokeWidth={1.6} fill={TONES.running.pill} />}
      {state === "ask" && <path d={ring(10, 10, 7, boil + 1, 1.4)} stroke={TONES.waiting.stroke} strokeWidth={1.8} fill={TONES.waiting.pill} />}
      {state === "ok" && <path {...pen} d="M 3 11 L 8 16 L 17 4" stroke={TONES.done.stroke} strokeWidth={2.2} />}
      {state === "bad" && (
        <>
          <path {...pen} d="M 4 4 L 16 16" stroke={TONES.failed.stroke} strokeWidth={2.2} />
          <path {...pen} d="M 16 4 L 4 16" stroke={TONES.failed.stroke} strokeWidth={2.2} style={draw ? { animationDelay: "160ms" } : undefined} />
        </>
      )}
      {state === "off" && <path {...pen} d="M 4 11 Q 10 9 16 10.5" stroke={TONES.idle.stroke} strokeWidth={2} />}
    </svg>
  );
}

// ---- 量大小 + 手绘框 ----

export function useSize(ref: RefObject<HTMLElement | null>): { w: number; h: number } {
  const [size, setSize] = useState({ w: 0, h: 0 });
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const read = () => setSize((s) => (s.w === el.offsetWidth && s.h === el.offsetHeight ? s : { w: el.offsetWidth, h: el.offsetHeight }));
    read();
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
  return size;
}

/** 盖在父元素上的手绘框（父元素要 `relative`）。`active` 时抖。 */
export function SketchBox({ w, h, seed, tone, active = false, radius = 9, width = 1.5, fill, draw = false }: { w: number; h: number; seed: number; tone: string; active?: boolean; radius?: number; width?: number; fill?: string; draw?: boolean }) {
  const boil = useBoil(active);
  if (!w || !h) return null;
  return (
    <svg aria-hidden width={w} height={h} className="pointer-events-none absolute left-0 top-0 overflow-visible">
      <path d={boxPath(w, h, radius, seed + boil)} pathLength={1} className={draw ? "od-draw od-draw-slow" : undefined} stroke={tone} strokeWidth={width} fill={fill ?? "none"} strokeLinecap="round" />
    </svg>
  );
}

// ---- 笔 ----

/** 跟在字尾的铅笔：自己不占位置，挂在最后一个字后面。 */
export function PencilTip() {
  return (
    <span aria-hidden className="od-tip">
      <svg width={1} height={1} className="overflow-visible">
        <g dangerouslySetInnerHTML={{ __html: PENCIL }} />
      </svg>
    </span>
  );
}

/** 一个个写出来的字，笔跟着走。`write` 为假（历史、减少动效）直接显示。 */
export function Written({ text, write, perChar = 42, delay = 0 }: { text: string; write: boolean; perChar?: number; delay?: number }) {
  const all = [...text];
  const [n, setN] = useState(() => (write && !reducedMotion() ? 0 : Infinity));
  const total = all.length;
  const done = n >= total;
  useEffect(() => {
    if (done) return;
    const t = window.setTimeout(() => setN((v) => v + 1), n === 0 ? delay + perChar : perChar);
    return () => window.clearTimeout(t);
  }, [n, done, perChar, delay]);
  return (
    <>
      {done ? text : all.slice(0, n).join("")}
      {!done && n > 0 && <PencilTip />}
    </>
  );
}

// ---- 演一遍 ----

/**
 * 从 0 到 1 走一遍，每帧调 `paint(p)`；`play` 为假或减少动效时直接 `paint(1)`。
 * `key` 变了重演（内容换了）。
 */
export function useScene(paint: (p: number, seconds: number) => void, ms: number, play: boolean, key: unknown) {
  const latest = useRef(paint);
  latest.current = paint;
  useLayoutEffect(() => {
    if (!play || reducedMotion()) {
      latest.current(1, ms / 1000);
      return;
    }
    let raf = 0;
    const t0 = performance.now();
    const step = (now: number) => {
      const p = Math.min(1, Math.max(0, (now - t0) / ms));
      latest.current(p, (now - t0) / 1000);
      if (p < 1) raf = requestAnimationFrame(step);
    };
    latest.current(0, 0);
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [play, ms, key]);
}

// ---- 测试那一排小圈 ----

const DOT = 21;
/** 一格一条用例：过的打勾、挂的画叉、正在跑的抖。太多就只画最后一排。 */
export function TestDots({ cases, running, max = 15 }: { cases: { ok: boolean; name: string }[]; running: boolean; max?: number }) {
  const boil = useBoil(running);
  const shown = cases.slice(-(running ? max - 1 : max));
  const { done, failed, idle, running: run } = TONES;
  return (
    <svg aria-hidden width={max * DOT} height={24} className="block max-w-full overflow-visible">
      {shown.map((c, i) => {
        const x = 11 + i * DOT;
        const tone = c.ok ? done : failed;
        return (
          <g key={`${cases.length - shown.length + i}`}>
            <path d={ring(x, 12, 8, i + 1, 0.8)} stroke={tone.stroke} strokeWidth={1.4} fill={c.ok ? done.bg : failed.bg} />
            <path className="od-draw" pathLength={1} d={c.ok ? `M ${x - 4} 12.5 L ${x - 1} 15.5 L ${x + 5} 7.5` : `M ${x - 3.5} 8.5 L ${x + 3.5} 15.5 M ${x + 3.5} 8.5 L ${x - 3.5} 15.5`} stroke={tone.stroke} strokeWidth={1.9} fill="none" strokeLinecap="round" />
          </g>
        );
      })}
      {running && <path d={ring(11 + shown.length * DOT, 12, 8, boil + 1, 1)} stroke={run.stroke} strokeWidth={1.4} fill={run.bg} />}
      {cases.length === 0 && !running && <path d={wobble([[4, 12], [60, 12]], 3, 1)} stroke={idle.stroke} strokeWidth={1.4} fill="none" />}
    </svg>
  );
}

/** 批准 / 拒绝时盖在卡上的章。 */
export function Stamp({ ok }: { ok: boolean }) {
  const tone = ok ? TONES.done : TONES.failed;
  return (
    <div aria-hidden className="od-stamp" style={{ color: tone.stroke, background: CARD_BG }}>
      <SketchBox w={86} h={42} seed={8} tone={tone.stroke} width={2.6} radius={8} />
      <span className="sw-hand relative">{ok ? "允许" : "拒绝"}</span>
    </div>
  );
}
