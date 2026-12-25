// 推理强度：输入框里的「舷窗」。画面和手势在 porthole.ts，这里管选了哪一档、键盘和读屏。

import { memo, useEffect, useMemo, useRef, useState } from "react";
import { effortStops } from "../../dock/effort";
import { useDarkTheme } from "../../dock/prefs";
import { useEscape } from "../escape";
import { Porthole } from "./porthole";
import "./effort.css";

const STEPS: Record<string, number> = { ArrowRight: 1, ArrowUp: 1, ArrowLeft: -1, ArrowDown: -1 };

export const EffortSlider = memo(function EffortSlider({
  options,
  value,
  fallback,
  onPick,
}: {
  options: string[];
  value: string;
  /** 模型自己的默认档；老 Dock 不报。 */
  fallback?: string;
  /** 改完才算数：回来之前先显示选的那档，没改成就滑回去。 */
  onPick: (effort: string) => Promise<unknown> | void;
}) {
  const dark = useDarkTheme();
  const key = options.join("\n");
  // eslint-disable-next-line react-hooks/exhaustive-deps
  const stops = useMemo(() => effortStops(options, value, fallback), [key, value, fallback]);
  const [want, setWant] = useState<string | null>(null);
  const [holding, setHolding] = useState(false);
  const indexOf = (id: string) => stops.findIndex((s) => s.id === id);
  const index = Math.max(0, want !== null && indexOf(want) >= 0 ? indexOf(want) : indexOf(value));
  const home = indexOf(fallback ?? "");

  const pick = (i: number) => {
    const next = stops[i]?.id;
    if (next === undefined || i === index) return;
    setWant(next);
    // 连着改几次，只有最后一次回来才放手。
    void Promise.resolve(onPick(next)).finally(() => setWant((cur) => (cur === next ? null : cur)));
  };
  const picked = useRef(pick);
  picked.current = pick;

  const slot = useRef<HTMLDivElement>(null);
  const orb = useRef<HTMLDivElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const tag = useRef<HTMLSpanElement>(null);
  const porthole = useRef<Porthole | null>(null);
  const first = useRef({ stops, index, home });
  first.current = { stops, index, home };

  useEffect(() => {
    const now = first.current;
    const view = new Porthole(
      { slot: slot.current!, orb: orb.current!, canvas: canvas.current!, tag: tag.current! },
      now.stops,
      now.index,
      now.home,
      (i) => picked.current(i),
      setHolding,
    );
    porthole.current = view;
    return () => {
      porthole.current = null;
      view.dispose();
    };
  }, []);
  useEffect(() => porthole.current?.update(stops, index, home, dark), [stops, index, home, dark]);
  useEscape(holding, () => porthole.current?.cancel(index));

  const go = (i: number) => {
    const to = Math.min(stops.length - 1, Math.max(0, i));
    porthole.current?.show(to);
    pick(to);
  };

  const longest = Math.max(...stops.map((s) => s.name.length));
  return (
    <div
      ref={slot}
      data-effort-slot
      className="relative hidden h-7 shrink-0 @[19rem]:block"
      style={{ width: longest > 2 ? Math.min(110, longest * 8 + 28) : 68 }}
    >
      <div
        ref={orb}
        role="slider"
        tabIndex={0}
        aria-label="推理强度（只改这个会话）"
        aria-valuemin={0}
        aria-valuemax={stops.length - 1}
        aria-valuenow={index}
        aria-valuetext={stops[index]?.name}
        className="effort-orb nodrag nopan"
        onKeyDown={(e) => {
          const to = e.key in STEPS ? index + STEPS[e.key] : e.key === "Home" ? 0 : e.key === "End" ? stops.length - 1 : null;
          if (to === null || e.metaKey || e.ctrlKey || e.altKey) return;
          e.preventDefault();
          e.stopPropagation();
          go(to);
        }}
        onFocus={(e) => e.currentTarget.matches(":focus-visible") && porthole.current?.show(index)}
        onBlur={() => porthole.current?.close()}
        onDoubleClick={() => home >= 0 && porthole.current?.twice && go(home)}
      >
        <canvas ref={canvas} aria-hidden className="pointer-events-none absolute max-w-none" />
        <span ref={tag} aria-hidden className="effort-tag" />
      </div>
    </div>
  );
});
