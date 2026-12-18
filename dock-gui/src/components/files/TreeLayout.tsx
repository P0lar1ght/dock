// 文件面板左边那棵树怎么摆：
// - 宽面板：树嵌在左边，右边缘能拖宽窄（双击回默认），头栏按钮收起 / 展开，宽度和收起都记住；
// - 窄面板（不到 NARROW 宽）：树不占位，预览铺满；头栏按钮从左边滑出一层抽屉，挑了文件就收回。

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent } from "react";

/** 面板窄于这个宽度：树改成抽屉，不和预览抢地方。 */
const NARROW = 520;
/** 树最窄；最宽另给预览留 {@link PREVIEW_MIN}。 */
const TREE_MIN = 160;
const TREE_MAX = 520;
const PREVIEW_MIN = 240;
const WIDTH_KEY = "dock-gui.files.treeWidth";
const OPEN_KEY = "dock-gui.files.treeOpen";

const readWidth = () => {
  const n = Number(localStorage.getItem(WIDTH_KEY));
  return Number.isFinite(n) && n >= TREE_MIN ? n : null;
};

export function useTreeLayout() {
  /** 树和预览那一行：量宽窄、算拖动上限。会话 / 出错时这一行不在，用回调 ref 跟着挂上卸下。 */
  const [row, setRow] = useState<HTMLDivElement | null>(null);
  const rowEl = useRef<HTMLDivElement | null>(null);
  rowEl.current = row;
  const [narrow, setNarrow] = useState(false);
  /** 拖过的宽度（px）；`null` = 默认（按面板宽度的一个比例）。 */
  const [width, setWidth] = useState<number | null>(readWidth);
  /** 宽面板里树开着没有（记住）。 */
  const [open, setOpen] = useState(() => localStorage.getItem(OPEN_KEY) !== "0");
  /** 窄面板里抽屉拉出来没有（不记）。 */
  const [drawer, setDrawer] = useState(false);
  const [dragging, setDragging] = useState(false);
  /** 拖到一半面板被卸掉（换页、关面板）：把窗口上的监听和拖动光标收掉。 */
  const stopDrag = useRef<(() => void) | null>(null);
  useEffect(() => () => stopDrag.current?.(), []);

  useLayoutEffect(() => {
    if (!row) return;
    const measure = () => {
      const w = row.getBoundingClientRect().width;
      // 还没布局（0 宽，面板在翻书动画里）先不认。
      if (w > 0) setNarrow(w < NARROW);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(row);
    return () => ro.disconnect();
  }, [row]);

  // 变宽回来抽屉就不用了。
  useLayoutEffect(() => {
    if (!narrow) setDrawer(false);
  }, [narrow]);

  const toggle = useCallback(() => {
    if (narrow) return setDrawer((d) => !d);
    setOpen((o) => {
      localStorage.setItem(OPEN_KEY, o ? "0" : "1");
      return !o;
    });
  }, [narrow]);

  /** 树右边缘的拖手：按下开始拖，拖动期间 iframe 不吞指针（同 SplitDivider 的 `split-dragging`）。 */
  const startResize = useCallback((e: ReactPointerEvent<HTMLElement>) => {
    if (e.button !== 0) return;
    const row = rowEl.current;
    const pane = e.currentTarget.parentElement;
    if (!row || !pane) return;
    e.preventDefault();
    const left = pane.getBoundingClientRect().left;
    const max = Math.max(TREE_MIN, Math.min(TREE_MAX, row.getBoundingClientRect().width - PREVIEW_MIN));
    const html = document.documentElement;
    html.classList.add("split-dragging");
    setDragging(true);
    let latest: number | null = null;
    let frame = 0;
    const move = (ev: PointerEvent) => {
      latest = Math.round(Math.min(max, Math.max(TREE_MIN, ev.clientX - left)));
      if (!frame)
        frame = requestAnimationFrame(() => {
          frame = 0;
          if (latest !== null) setWidth(latest);
        });
    };
    const detach = () => {
      stopDrag.current = null;
      cancelAnimationFrame(frame);
      html.classList.remove("split-dragging");
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", end);
      window.removeEventListener("pointercancel", end);
      window.removeEventListener("blur", end);
    };
    const end = () => {
      detach();
      setDragging(false);
      if (latest !== null) {
        setWidth(latest);
        localStorage.setItem(WIDTH_KEY, String(latest));
      }
    };
    stopDrag.current = detach;
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", end);
    window.addEventListener("pointercancel", end);
    window.addEventListener("blur", end);
  }, []);

  const resetWidth = useCallback(() => {
    setWidth(null);
    localStorage.removeItem(WIDTH_KEY);
  }, []);

  /** 树现在看不看得见（嵌着开着，或抽屉拉出来）。 */
  const visible = narrow ? drawer : open;
  return { rowRef: setRow, narrow, width, open, drawer, setDrawer, dragging, visible, toggle, startResize, resetWidth };
}

export type TreeLayout = ReturnType<typeof useTreeLayout>;

/** 树那一栏的 class / style：嵌着（可拖宽、收起时宽度收到 0）或抽屉（浮在预览上）。 */
export function treePaneProps(t: TreeLayout): { className: string; style: CSSProperties; inert?: boolean } {
  const base = "flex shrink-0 flex-col overflow-hidden border-line-soft bg-pane";
  if (t.narrow)
    return {
      className: `${base} absolute inset-y-0 left-0 z-20 border-r shadow-[8px_0_24px_rgba(0,0,0,0.1)] transition-transform duration-[var(--dur-base)] ease-out`,
      style: { width: "min(300px, 85%)", transform: t.drawer ? "translateX(0)" : "translateX(-105%)" },
      inert: !t.drawer,
    };
  return {
    className: `${base} relative ${t.open ? "border-r" : ""} ${t.dragging ? "" : "transition-[width] duration-[var(--dur-base)] ease-out"}`,
    // 拖过的宽度照用，但面板变窄了也给预览留 PREVIEW_MIN（落盘的值不动，宽回来就还原）。
    style: { width: t.open ? (t.width !== null ? `min(${t.width}px, calc(100% - ${PREVIEW_MIN}px))` : "clamp(200px,38%,270px)") : 0 },
    inert: !t.open,
  };
}

/** 树右边缘的拖手（只在嵌着、开着时有）。命中区比线宽，悬停 / 拖动时线变蓝；双击回默认宽度。 */
export function TreeResizer({ t }: { t: TreeLayout }) {
  if (t.narrow || !t.open) return null;
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      title="拖动调整宽度，双击恢复默认"
      onPointerDown={t.startResize}
      onDoubleClick={t.resetWidth}
      className="group absolute inset-y-0 right-0 z-10 flex w-[6px] cursor-col-resize justify-end"
    >
      <div
        className={`h-full w-px transition-colors duration-[var(--dur-fast)] ${
          t.dragging ? "bg-accent" : "bg-transparent group-hover:bg-accent"
        }`}
      />
    </div>
  );
}

/** 每深一层缩进多少。 */
const INDENT_STEP = 12;

/**
 * 第 `depth` 层的缩进（再加 `extra`）。不超过「这一栏宽度 - 120px」：再深也给名字留出地方，
 * 层级靠参考线分（百分比按行宽算，行宽 = 这一栏）。
 */
export function treeIndent(depth: number, extra = 0): string {
  return `min(${8 + depth * INDENT_STEP + extra}px, calc(100% - ${120 - extra}px))`;
}
