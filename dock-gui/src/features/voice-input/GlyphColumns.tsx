// 语音输入时输入框下方的字符柱（黑客帝国那种字，往上冒）：
// - 一列一串字往上冒，列高跟着声音的频段起伏：低频在中间、高频往两边，左右对称；
// - 列顶那个字最亮，越往下越暗；字时不时换一个，片假名有的左右翻过来；
// - 安静时只剩最底下一排微微闪。
// 黑白两色：浅色主题墨色、深色主题白色（深色时列顶带一点光晕）。canvas 2D 画，主题用 useDarkTheme 取。
// `handle.peak()` 给飞字用：最高那几列里挑一列的列顶（视口坐标）。

import { useEffect, useRef, type RefObject } from "react";
import { useDarkTheme } from "../../dock/prefs";
import { mirrorable, randomGlyph } from "./glyphs";
import type { LevelFeed } from "./levels";

export type StripMode = "starting" | "listening" | "stopping" | "closing";

export interface ColumnsHandle {
  /** 最高那几列里挑一列的列顶（视口坐标）；还没画出来是 null。 */
  peak: () => { x: number; y: number } | null;
}

/** 字号（px）：飞字起飞时也是这么大。 */
export const GLYPH_PX = 11;
const CELL_W = 12;
const CELL_H = 12;
const FONT = `${GLYPH_PX}px "SF Mono", ui-monospace, Menlo, monospace`;

interface Column {
  /** 平滑后的高度（0–1）。 */
  level: number;
  /** 每列固定的一点随机：同一频段的相邻两列不一样高。 */
  jitter: number;
  /** 往上冒的进度（0–1 行）。 */
  offset: number;
  /** 从下往上。 */
  cells: { glyph: string; flip: boolean; shade: number }[];
}

const cell = () => {
  const glyph = randomGlyph();
  return { glyph, flip: mirrorable(glyph) && Math.random() < 0.35, shade: 0.75 + Math.random() * 0.25 };
};

const column = (rows: number): Column => ({
  level: 0,
  jitter: Math.random(),
  offset: Math.random(),
  cells: Array.from({ length: rows }, cell),
});

export function GlyphColumns({
  feed,
  mode,
  handle,
  reserveRight = 0,
}: {
  feed: LevelFeed;
  mode: StripMode;
  handle: RefObject<ColumnsHandle | null>;
  /** 右边留给提示字的宽度（px）：那几列压暗。 */
  reserveRight?: number;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const dark = useDarkTheme();
  const live = useRef({ mode, reserveRight, dark });
  live.current = { mode, reserveRight, dark };

  useEffect(() => {
    const canvas = canvasRef.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    let cols: Column[] = [];
    let rows = 1;
    let width = 0;
    let height = 0;

    const resize = () => {
      // 按布局像素画（祖先上可能有 CSS zoom），底图按实际显示的像素放大，不糊。
      width = canvas.clientWidth;
      height = canvas.clientHeight;
      const rect = canvas.getBoundingClientRect();
      const scale = (width > 0 ? rect.width / width : 1) * (window.devicePixelRatio || 1);
      canvas.width = Math.max(1, Math.round(width * scale));
      canvas.height = Math.max(1, Math.round(height * scale));
      ctx.setTransform(scale, 0, 0, scale, 0, 0);
      rows = Math.max(1, Math.floor(height / CELL_H));
      const n = Math.max(1, Math.floor(width / CELL_W));
      cols = Array.from({ length: n }, (_, i) => cols[i] ?? column(rows + 2));
      for (const c of cols) while (c.cells.length < rows + 2) c.cells.push(cell());
    };
    const observer = new ResizeObserver(resize);
    observer.observe(canvas);
    resize();

    const left = () => (width - cols.length * CELL_W) / 2 + CELL_W / 2;
    /** 这一列亮到第几行（至少一行：安静时底下那排）；顶上留小半行，列顶的字不被切掉。 */
    const heightOf = (c: Column) => Math.max(1, c.level * (rows - 0.4));

    handle.current = {
      peak: () => {
        if (cols.length === 0) return null;
        const top = Math.max(...cols.map((c) => c.level));
        // 最高的那几列里随便挑一列：一串字不都从同一个点出来。
        const near = cols.map((c, i) => ({ c, i })).filter(({ c }) => c.level >= top * 0.8);
        const { c, i } = near[Math.floor(Math.random() * near.length)];
        const rect = canvas.getBoundingClientRect();
        const sx = width > 0 ? rect.width / width : 1;
        const sy = height > 0 ? rect.height / height : 1;
        const y = height - (heightOf(c) - 0.5) * CELL_H;
        return { x: rect.left + (left() + i * CELL_W) * sx, y: rect.top + y * sy };
      },
    };

    let last = performance.now();
    let fade = 0;
    let raf = 0;
    const draw = (now: number) => {
      raf = window.requestAnimationFrame(draw);
      const dt = Math.min(0.1, (now - last) / 1000);
      last = now;
      const { mode, reserveRight, dark } = live.current;
      fade += ((mode === "closing" ? 0 : 1) - fade) * Math.min(1, dt * 9);
      const bands = mode === "listening" || mode === "stopping" ? feed.advance(dt) : null;
      const ink = dark ? "245,245,247" : "29,29,31";

      ctx.clearRect(0, 0, width, height);
      ctx.font = FONT;
      ctx.textAlign = "center";
      ctx.textBaseline = "middle";
      const n = cols.length;
      const center = (n - 1) / 2;
      const x0 = left();
      const reserveFrom = width - reserveRight;

      for (let i = 0; i < n; i++) {
        const c = cols[i];
        // 对称：中间低频、两边高频；落在两段之间的插值。
        let target = 0;
        if (bands?.length) {
          const pos = (center > 0 ? Math.abs(i - center) / center : 0) * (bands.length - 1);
          const lo = Math.floor(pos);
          const hi = Math.min(bands.length - 1, lo + 1);
          const v = bands[lo] + (bands[hi] - bands[lo]) * (pos - lo);
          target = Math.min(1, v * (0.8 + c.jitter * 0.4));
        }
        // 起得快、落得慢。
        c.level += (target - c.level) * Math.min(1, dt * (target > c.level ? 20 : 5));

        // 往上冒：新字从底下进来，最上面的出去。
        if (!reduce) c.offset += (1.1 + c.level * 7) * dt;
        while (c.offset >= 1) {
          c.offset -= 1;
          c.cells.pop();
          c.cells.unshift(cell());
        }
        // 时不时换字：声音越大换得越勤。
        const churn = dt * (0.8 + c.level * 6);
        for (let r = 0; r < c.cells.length; r++) if (Math.random() < churn) c.cells[r] = cell();

        const h = heightOf(c);
        const x = x0 + i * CELL_W;
        const dim = x > reserveFrom ? 0.12 : 1;
        const quiet = c.level < 0.08;
        for (let r = 0; r < c.cells.length; r++) {
          const p = r + c.offset;
          if (p >= h + 0.5) break;
          const y = height - (p + 0.5) * CELL_H;
          if (y < -CELL_H) break;
          const isHead = !quiet && p >= h - 1;
          // 越靠上越亮，列顶最亮；超过列高的那半行淡出。
          let a = quiet ? 0.28 : isHead ? 0.95 : 0.16 + 0.5 * (p / h);
          if (p > h - 0.5) a *= Math.max(0, h + 0.5 - p);
          a *= c.cells[r].shade * fade * dim;
          if (a < 0.02) continue;
          ctx.fillStyle = `rgba(${ink},${a.toFixed(3)})`;
          if (dark && isHead) {
            ctx.shadowColor = `rgba(${ink},0.7)`;
            ctx.shadowBlur = 6;
          }
          const { glyph, flip } = c.cells[r];
          if (flip) {
            ctx.save();
            ctx.translate(x, y);
            ctx.scale(-1, 1);
            ctx.fillText(glyph, 0, 0);
            ctx.restore();
          } else {
            ctx.fillText(glyph, x, y);
          }
          if (dark && isHead) ctx.shadowBlur = 0;
        }
      }
    };
    raf = window.requestAnimationFrame(draw);
    return () => {
      window.cancelAnimationFrame(raf);
      observer.disconnect();
      handle.current = null;
    };
  }, [feed, handle]);

  return <canvas ref={canvasRef} aria-hidden className="block size-full" />;
}
