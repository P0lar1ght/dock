// 点缩略图看大图。设计：wonder-ui/chat/Images（iten Gemini-Image Preview）。
// 深色遮罩 + 居中大图 + 顶部说明和关闭；Esc / 点遮罩关。
// 一组图给 `nav`：左右键、两边的箭头翻。滚轮 / 双指放大，双击放大和还原，放大后能拖。

import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { createPortal } from "react-dom";
import { ChevronLeft, ChevronRight, X } from "lucide-react";

export interface ViewerNav {
  index: number;
  total: number;
  go: (delta: number) => void;
}

const MAX_ZOOM = 6;
const FIT = { z: 1, x: 0, y: 0 };

export function ImageViewer({
  url,
  caption,
  onClose,
  nav,
}: {
  /** `null` = 还在读（翻到一张没加载过的）。 */
  url: string | null;
  caption: string;
  onClose: () => void;
  nav?: ViewerNav;
}) {
  const [view, setView] = useState(FIT);
  const drag = useRef<{ x: number; y: number } | null>(null);
  const stage = useRef<HTMLDivElement>(null);
  const many = !!nav && nav.total > 1;

  useEffect(() => setView(FIT), [url]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const step = e.key === "ArrowLeft" ? -1 : e.key === "ArrowRight" ? 1 : 0;
      if (e.key !== "Escape" && !(many && step)) return;
      // 捕获阶段拦下：别让底下的弹层（设置页、预设编辑器）也收到 Esc。
      e.stopPropagation();
      if (step) nav!.go(step);
      else onClose();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose, many, nav]);

  // React 的 onWheel 是 passive 的，拦不住底下跟着滚：自己挂。
  useEffect(() => {
    const el = stage.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      setView((v) => {
        const z = Math.min(MAX_ZOOM, Math.max(1, v.z * Math.exp(-e.deltaY * (e.ctrlKey ? 0.01 : 0.002))));
        return z === 1 ? FIT : { ...v, z };
      });
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  const onDown = (e: ReactPointerEvent<HTMLImageElement>) => {
    e.stopPropagation();
    if (view.z === 1 || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX - view.x, y: e.clientY - view.y };
  };
  const onMove = (e: ReactPointerEvent<HTMLImageElement>) => {
    const from = drag.current;
    if (from) setView((v) => ({ ...v, x: e.clientX - from.x, y: e.clientY - from.y }));
  };
  const onUp = () => (drag.current = null);

  const arrow = (delta: number, label: string, Icon: typeof ChevronLeft, side: string) => (
    <button
      type="button"
      title={label}
      aria-label={label}
      onMouseDown={(e) => e.stopPropagation()}
      onClick={() => nav!.go(delta)}
      className={`motion-colors absolute top-1/2 z-[1] flex size-10 -translate-y-1/2 items-center justify-center rounded-full bg-black/40 text-white hover:bg-black/60 ${side}`}
    >
      <Icon size={20} />
    </button>
  );

  // 挂到 body：在对话流里渲染会被滚动区的渐隐遮罩、动画的 transform 裁在那一栏里。
  // 点击照样沿 React 树冒泡，拦住，别让底下的工具卡跟着收起。
  return createPortal(
    <div
      ref={stage}
      role="dialog"
      aria-label="图片预览"
      onMouseDown={onClose}
      onClick={(e) => e.stopPropagation()}
      className="enter-fade fixed inset-0 z-[60] flex flex-col items-center justify-center gap-3 overflow-hidden bg-black/80 p-8"
    >
      <div className="z-[1] flex w-full max-w-[90vw] items-center justify-between gap-4">
        <span className="min-w-0 truncate text-[13px] font-medium text-white">{caption}</span>
        <div className="flex shrink-0 items-center gap-3">
          {many && (
            <span className="text-[12.5px] tabular-nums text-white/70">
              {nav.index + 1} / {nav.total}
            </span>
          )}
          <button
            type="button"
            title="关闭 Esc"
            onClick={onClose}
            className="motion-colors flex size-[30px] items-center justify-center rounded-full bg-white/10 text-white hover:bg-white/20"
          >
            <X size={16} />
          </button>
        </div>
      </div>
      {url ? (
        <img
          key={url}
          src={url}
          alt={caption}
          draggable={false}
          onMouseDown={(e) => e.stopPropagation()}
          onPointerDown={onDown}
          onPointerMove={onMove}
          onPointerUp={onUp}
          onPointerCancel={onUp}
          onDoubleClick={() => setView((v) => (v.z > 1 ? FIT : { ...FIT, z: 2.5 }))}
          // 位移用 translate / scale 两个独立属性：pop-in 占着 transform。
          style={{ translate: `${view.x}px ${view.y}px`, scale: `${view.z}`, cursor: view.z > 1 ? "grab" : "zoom-in" }}
          className="theme-keep pop-in max-h-[80vh] max-w-[90vw] rounded-lg border border-white/10 bg-white object-contain shadow-2xl"
        />
      ) : (
        <span className="flex h-[40vh] items-center text-[13px] text-white/70">正在读…</span>
      )}
      {many && arrow(-1, "上一张", ChevronLeft, "left-3")}
      {many && arrow(1, "下一张", ChevronRight, "right-3")}
    </div>,
    document.body,
  );
}
