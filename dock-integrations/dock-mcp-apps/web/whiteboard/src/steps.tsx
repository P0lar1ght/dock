import { useEffect, useRef, useState } from "react";
import type { El } from "./geometry";

/* eslint-disable @typescript-eslint/no-explicit-any */

export interface DirectorCue {
  kind: "focus" | "pulse" | "point" | "send";
  ids?: string[];
  id?: string;
  x?: number;
  y?: number;
  from?: string;
  to?: string;
  arrowId?: string;
  color?: string;
  durationMs?: number;
}

export interface TraceStep {
  runId: string;
  targetRev: number;
  step: number;
  total: number;
  say: string;
  elements: Record<string, any>[];
  pending: Record<string, any>[];
  cues: DirectorCue[];
}

export interface LiveStepPreview {
  say: string;
  active: boolean;
}

export interface OverlayApi {
  getSceneElementsIncludingDeleted: () => readonly El[];
  getAppState: () => Record<string, any>;
}

interface Pt {
  x: number;
  y: number;
}

function toScreen(p: Pt, appState: Record<string, any>): Pt {
  const z = typeof appState.zoom?.value === "number" ? appState.zoom.value : 1;
  const sx = typeof appState.scrollX === "number" ? appState.scrollX : 0;
  const sy = typeof appState.scrollY === "number" ? appState.scrollY : 0;
  return { x: (p.x + sx) * z, y: (p.y + sy) * z };
}

function zoomOf(appState: Record<string, any>): number {
  return typeof appState.zoom?.value === "number" ? appState.zoom.value : 1;
}

function findBox(elements: readonly El[], id: string): { x: number; y: number; w: number; h: number; cx: number; cy: number } | null {
  const el = elements.find((e) => !e.isDeleted && e.id === id);
  if (!el) return null;
  if (Array.isArray((el as any).points) && (el as any).points.length > 0) {
    const pts = (el as any).points as number[][];
    let minX = Infinity;
    let minY = Infinity;
    let maxX = -Infinity;
    let maxY = -Infinity;
    for (const [px, py] of pts) {
      minX = Math.min(minX, el.x + px);
      minY = Math.min(minY, el.y + py);
      maxX = Math.max(maxX, el.x + px);
      maxY = Math.max(maxY, el.y + py);
    }
    const w = Math.max(12, maxX - minX);
    const h = Math.max(12, maxY - minY);
    return { x: minX, y: minY, w, h, cx: minX + w / 2, cy: minY + h / 2 };
  }
  const w = Math.abs(el.width ?? 0);
  const h = Math.abs(el.height ?? 0);
  return { x: el.x, y: el.y, w, h, cx: el.x + w / 2, cy: el.y + h / 2 };
}

function arrowPolyline(elements: readonly El[], cue: DirectorCue): Pt[] {
  if (cue.arrowId) {
    const arrow = elements.find((e) => !e.isDeleted && e.id === cue.arrowId) as any;
    if (arrow && Array.isArray(arrow.points) && arrow.points.length >= 2) {
      return arrow.points.map(([px, py]: number[]) => ({ x: arrow.x + px, y: arrow.y + py }));
    }
  }
  const a = cue.from ? findBox(elements, cue.from) : null;
  const b = cue.to ? findBox(elements, cue.to) : null;
  if (a && b) return [{ x: a.cx, y: a.cy }, { x: b.cx, y: b.cy }];
  return [];
}

function samplePolyline(pts: Pt[], tRaw: number): Pt | null {
  if (pts.length === 0) return null;
  if (pts.length === 1) return pts[0];
  const t = Math.max(0, Math.min(1, tRaw));
  const segs: number[] = [];
  let total = 0;
  for (let i = 1; i < pts.length; i++) {
    const d = Math.hypot(pts[i].x - pts[i - 1].x, pts[i].y - pts[i - 1].y);
    segs.push(d);
    total += d;
  }
  if (total < 1e-3) return pts[0];
  let remain = total * t;
  for (let i = 0; i < segs.length; i++) {
    const len = segs[i];
    if (remain <= len || i === segs.length - 1) {
      const k = len > 1e-6 ? remain / len : 0;
      return {
        x: pts[i].x + (pts[i + 1].x - pts[i].x) * k,
        y: pts[i].y + (pts[i + 1].y - pts[i].y) * k,
      };
    }
    remain -= len;
  }
  return pts[pts.length - 1];
}

function easeInOut(t: number): number {
  return t < 0.5 ? 2 * t * t : 1 - Math.pow(-2 * t + 2, 2) / 2;
}

export function stepDurationMs(step: TraceStep): number {
  let maxCue = 1050;
  for (const c of step.cues ?? []) {
    if (typeof c.durationMs === "number") maxCue = Math.max(maxCue, c.durationMs + 250);
    else if (c.kind === "point" || c.kind === "send") maxCue = Math.max(maxCue, 1250);
  }
  return maxCue;
}

export function extractLatestRun(trace: readonly TraceStep[] | undefined, rev: number): TraceStep[] | null {
  if (!trace || trace.length === 0) return null;
  const tail = trace[trace.length - 1];
  if (!tail || tail.targetRev !== rev) return null;
  return trace.filter((s) => s.runId === tail.runId);
}

export function latestRunAll(trace: readonly TraceStep[] | undefined): TraceStep[] {
  if (!trace || trace.length === 0) return [];
  const lastRun = trace[trace.length - 1]?.runId;
  return lastRun ? trace.filter((s) => s.runId === lastRun) : [];
}

export function DirectorOverlay({
  apiRef,
  cues,
  cueKey,
}: {
  apiRef: { current: OverlayApi | null };
  cues: readonly DirectorCue[];
  cueKey: string;
}) {
  const [elapsed, setElapsed] = useState(0);
  const startRef = useRef<number>(0);

  const visualCues = cues.filter((c) => c.kind !== "focus");
  const maxDur = visualCues.reduce((acc, c) => Math.max(acc, c.durationMs ?? 1100), 0);

  useEffect(() => {
    if (visualCues.length === 0) {
      setElapsed(0);
      return;
    }
    startRef.current = performance.now();
    setElapsed(0);
    let raf = 0;
    const tick = (now: number) => {
      const dt = now - startRef.current;
      setElapsed(dt);
      if (dt < maxDur + 120) {
        raf = window.requestAnimationFrame(tick);
      }
    };
    raf = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(raf);
  }, [cueKey, cues.length]);

  const api = apiRef.current;
  if (!api || visualCues.length === 0 || elapsed > maxDur + 100) return null;
  const elements = api.getSceneElementsIncludingDeleted();
  const appState = api.getAppState();
  const z = zoomOf(appState);

  return (
    <svg className="director-overlay" aria-hidden="true">
      {visualCues.map((cue, idx) => {
        const dur = cue.durationMs ?? 1100;
        const p = Math.max(0, Math.min(1, elapsed / dur));
        if (elapsed > dur + 80) return null;
        if (cue.kind === "pulse" && cue.id) {
          const box = findBox(elements, cue.id);
          if (!box) return null;
          const tl = toScreen({ x: box.x, y: box.y }, appState);
          const pad = 6 + Math.sin(p * Math.PI * 2) * 5;
          const alpha = 1 - Math.pow(p, 1.8) * 0.65;
          return (
            <g key={`pulse-${idx}`}>
              <rect
                x={tl.x - pad}
                y={tl.y - pad}
                width={box.w * z + pad * 2}
                height={box.h * z + pad * 2}
                rx={12}
                fill="rgba(112, 72, 232, 0.08)"
                stroke="#7048e8"
                strokeWidth={2.5}
                strokeOpacity={alpha}
              />
              <rect
                x={tl.x - pad * 1.6}
                y={tl.y - pad * 1.6}
                width={box.w * z + pad * 3.2}
                height={box.h * z + pad * 3.2}
                rx={15}
                fill="none"
                stroke="#4c6ef5"
                strokeWidth={1.5}
                strokeOpacity={alpha * 0.5}
              />
            </g>
          );
        }
        if (cue.kind === "point") {
          const box = cue.id ? findBox(elements, cue.id) : null;
          const target = box ? { x: box.cx, y: box.cy } : typeof cue.x === "number" && typeof cue.y === "number" ? { x: cue.x, y: cue.y } : null;
          if (!target) return null;
          const sp = toScreen(target, appState);
          const wave = (p * 1.6) % 1;
          const alpha = 1 - Math.pow(p, 2.2) * 0.7;
          return (
            <g key={`point-${idx}`} transform={`translate(${sp.x}, ${sp.y})`} opacity={alpha}>
              <circle r={8 + wave * 24} fill="none" stroke="#e03131" strokeWidth={2} strokeOpacity={1 - wave} />
              <circle r={6} fill="#e03131" stroke="#fff" strokeWidth={2} />
            </g>
          );
        }
        if (cue.kind === "send") {
          const pts = arrowPolyline(elements, cue);
          if (pts.length < 2) return null;
          const e = easeInOut(p);
          const head = samplePolyline(pts, e);
          const tail = samplePolyline(pts, Math.max(0, e - 0.14));
          if (!head) return null;
          const sh = toScreen(head, appState);
          const st = tail ? toScreen(tail, appState) : sh;
          const color = cue.color || "#f08c00";
          const alpha = p > 0.88 ? (1 - p) / 0.12 : 1;
          return (
            <g key={`send-${idx}`} opacity={alpha}>
              <line x1={st.x} y1={st.y} x2={sh.x} y2={sh.y} stroke={color} strokeWidth={4} strokeLinecap="round" strokeOpacity={0.45} />
              <circle cx={sh.x} cy={sh.y} r={12} fill={color} fillOpacity={0.22} />
              <circle cx={sh.x} cy={sh.y} r={6} fill={color} stroke="#fff" strokeWidth={2} />
            </g>
          );
        }
        return null;
      })}
    </svg>
  );
}

export function StepsPanel({
  mode,
  items,
  activeIndex,
  paused,
  collapsed,
  hasReplayable,
  hasSidebar,
  onToggleCollapse,
  onSelectStep,
  onPrev,
  onNext,
  onTogglePause,
  onReplay,
  onFinish,
}: {
  mode: "idle" | "live" | "playing" | "review";
  items: readonly { say: string; active?: boolean }[];
  activeIndex: number;
  paused: boolean;
  collapsed: boolean;
  hasReplayable: boolean;
  hasSidebar?: boolean;
  onToggleCollapse: () => void;
  onSelectStep: (idx: number) => void;
  onPrev: () => void;
  onNext: () => void;
  onTogglePause: () => void;
  onReplay: () => void;
  onFinish: () => void;
}) {
  if (mode === "idle" && !hasReplayable) return null;
  const activeItem = items[activeIndex] ?? items.find((s) => s.active) ?? items[items.length - 1];
  const showBanner = mode !== "idle" && activeItem;

  return (
    <>
      {showBanner && (
        <div className={`step-caption step-caption--${mode}`}>
          <span className="step-badge">
            {mode === "live" ? "流式规划" : mode === "playing" ? (paused ? "已暂停" : "分步施工") : "步骤回看"}
          </span>
          <span className="step-say">{activeItem.say}</span>
          {(mode === "playing" || mode === "review") && (
            <button className="step-finish-btn" onClick={onFinish}>
              {mode === "review" ? "回到可编辑画布" : "直达终态并编辑"}
            </button>
          )}
        </div>
      )}

      {items.length > 0 && (
        <div className={`steps-dock ${collapsed ? "is-collapsed" : ""} ${hasSidebar ? "has-sidebar" : ""}`}>
          <div className="steps-head">
            <button className="steps-title-btn" onClick={onToggleCollapse}>
              <span>{collapsed ? "▸" : "▾"}</span>
              <span>
                施工步骤 ({Math.min(activeIndex + 1, items.length)}/{items.length})
              </span>
            </button>
            <div className="steps-actions">
              {mode === "idle" && hasReplayable && (
                <button className="step-ctl" onClick={onReplay} title="按步骤重播">
                  重播
                </button>
              )}
              {(mode === "playing" || mode === "review") && (
                <>
                  <button className="step-ctl" onClick={onPrev} disabled={activeIndex <= 0} title="上一步">
                    ‹
                  </button>
                  {mode === "playing" && (
                    <button className="step-ctl" onClick={onTogglePause} title={paused ? "继续播放" : "暂停"}>
                      {paused ? "▶" : "❚❚"}
                    </button>
                  )}
                  <button className="step-ctl" onClick={onNext} disabled={activeIndex >= items.length - 1} title="下一步">
                    ›
                  </button>
                  {mode === "review" && (
                    <button className="step-ctl" onClick={onReplay} title="从头播放">
                      重播
                    </button>
                  )}
                </>
              )}
            </div>
          </div>

          {!collapsed && (
            <ol className="steps-list">
              {items.map((item, idx) => {
                const current = mode === "live" ? !!item.active : mode !== "idle" && idx === activeIndex;
                const done = mode === "idle" || (mode === "live" ? !item.active && idx < items.length - 1 : idx < activeIndex);
                const clickable = mode !== "live" && hasReplayable;
                return (
                  <li
                    key={`${idx}-${item.say}`}
                    className={`steps-item ${current ? "is-current" : ""} ${done ? "is-done" : ""} ${clickable ? "is-clickable" : ""}`}
                    onClick={() => {
                      if (clickable) onSelectStep(idx);
                    }}
                  >
                    <span className="steps-dot">{current ? "●" : done ? "✓" : idx + 1}</span>
                    <span className="steps-text">{item.say}</span>
                  </li>
                );
              })}
            </ol>
          )}
        </div>
      )}
    </>
  );
}
