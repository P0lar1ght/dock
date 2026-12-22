// 施工回放的界面：导演提示叠层（point 光圈、send 光点）与步骤面板（字幕、进度条、播放 / 暂停、倍速、朗读、导出视频）。
// 画面本身由 timeline.ts 逐帧算出，main.tsx 交给 Excalidraw。

import { minJerk, pointAt, type Pt } from "./motion";
import type { ActiveCue } from "./timeline";

export interface LiveStepPreview {
  say: string;
  active: boolean;
}

export type PlayMode = "idle" | "playing" | "paused";

/** 屏幕上的导演提示（pulse 已经画在元素上，这里不重复）。 */
export function DirectorOverlay({ cues, toScreen, zoom }: { cues: readonly ActiveCue[]; toScreen: (p: Pt) => Pt; zoom: number }) {
  if (!cues.some((c) => c.cue.kind === "point" || c.cue.kind === "send")) return null;
  const s = Math.max(0.6, Math.min(1.6, zoom));
  return (
    <svg className="director-overlay" aria-hidden="true">
      {cues.map((a, idx) => {
        if (a.cue.kind === "point" && a.target) {
          const sp = toScreen(a.target);
          const wave = (a.p * 1.6) % 1;
          const alpha = 1 - Math.pow(a.p, 2.2) * 0.7;
          return (
            <g key={`point-${idx}`} transform={`translate(${sp.x}, ${sp.y})`} opacity={alpha}>
              <circle r={(8 + wave * 24) * s} fill="none" stroke="#e03131" strokeWidth={2} strokeOpacity={1 - wave} />
              <circle r={6 * s} fill="#e03131" stroke="#fff" strokeWidth={2} />
            </g>
          );
        }
        if (a.cue.kind === "send" && a.paths?.length) {
          const color = a.cue.color || "#f08c00";
          const e = minJerk(a.p);
          const alpha = a.p > 0.88 ? (1 - a.p) / 0.12 : 1;
          return (
            <g key={`send-${idx}`} opacity={alpha}>
              {a.paths.map((path, k) => {
                const head = toScreen(pointAt(path, e));
                const tail = toScreen(pointAt(path, Math.max(0, e - 0.14)));
                return (
                  <g key={k}>
                    <line x1={tail.x} y1={tail.y} x2={head.x} y2={head.y} stroke={color} strokeWidth={4 * s} strokeLinecap="round" strokeOpacity={0.45} />
                    <circle cx={head.x} cy={head.y} r={12 * s} fill={color} fillOpacity={0.22} />
                    <circle cx={head.x} cy={head.y} r={6 * s} fill={color} stroke="#fff" strokeWidth={2} />
                  </g>
                );
              })}
            </g>
          );
        }
        return null;
      })}
    </svg>
  );
}

const fmt = (s: number) => {
  const v = Math.max(0, Math.round(s));
  return `${Math.floor(v / 60)}:${String(v % 60).padStart(2, "0")}`;
};

export const SPEEDS = [1, 1.5, 2, 0.5] as const;

export function StepsPanel(props: {
  mode: PlayMode | "live";
  items: readonly { say: string; active?: boolean }[];
  activeIndex: number;
  caption: string | null;
  t: number;
  duration: number;
  speed: number;
  voice: boolean | null;
  /** 配音用的音色；null = 没配语音服务，朗读走系统语音。 */
  dub: string | null;
  /** 播到这里，配音还没合成好。 */
  waiting: boolean;
  exporting: number | string | null;
  collapsed: boolean;
  hasReplayable: boolean;
  hasSidebar?: boolean;
  onToggleCollapse: () => void;
  onSelectStep: (idx: number) => void;
  onPlayPause: () => void;
  onSeek: (t: number) => void;
  onReplay: () => void;
  onFinish: () => void;
  onSpeed: () => void;
  onVoice: () => void;
  onExport: () => void;
}) {
  const { mode, items, activeIndex } = props;
  if (mode === "idle" && !props.hasReplayable) return null;
  const live = mode === "live";
  const playing = mode === "playing" || mode === "paused";
  const activeItem = items[activeIndex] ?? items.find((s) => s.active) ?? items[items.length - 1];
  const bannerText = live ? activeItem?.say : props.caption;

  return (
    <>
      {(live || playing) && bannerText && (
        <div className={`step-caption step-caption--${mode}`}>
          {live && <span className="step-badge">流式规划</span>}
          <span className="step-say">{bannerText}</span>
        </div>
      )}

      {items.length > 0 && (
        <div className={`steps-dock ${props.collapsed ? "is-collapsed" : ""} ${props.hasSidebar ? "has-sidebar" : ""} ${playing ? "is-playing" : ""}`}>
          <div className="steps-head">
            <button className="steps-title-btn" onClick={props.onToggleCollapse}>
              <span>{props.collapsed ? "▸" : "▾"}</span>
              <span>
                施工步骤 ({Math.min(Math.max(activeIndex, 0) + 1, items.length)}/{items.length})
              </span>
            </button>
            {!live && (
              <div className="steps-actions">
                {mode === "idle" ? (
                  <button className="step-ctl" onClick={props.onReplay} title="从头播放">
                    ▶ 重播
                  </button>
                ) : (
                  <>
                    <button className="step-ctl" onClick={props.onPlayPause} title={mode === "playing" ? "暂停（空格）" : "继续（空格）"}>
                      {mode === "playing" ? "❚❚" : "▶"}
                    </button>
                    <button className="step-ctl" onClick={props.onFinish} title="跳到最后，回到可编辑的画布">
                      ⏭
                    </button>
                  </>
                )}
              </div>
            )}
          </div>

          {!props.collapsed && !live && (
            <div className="steps-bar">
              <input
                className="steps-seek"
                type="range"
                min={0}
                max={Math.max(1, Math.round(props.duration * 10))}
                value={Math.round((mode === "idle" ? props.duration : props.t) * 10)}
                aria-label="播放位置"
                onChange={(e) => props.onSeek(Number(e.currentTarget.value) / 10)}
              />
              <span className="steps-time">
                {props.waiting && mode === "playing" ? "配音合成中…" : `${fmt(mode === "idle" ? props.duration : props.t)} / ${fmt(props.duration)}`}
              </span>
              <button className="step-ctl" onClick={props.onSpeed} title="播放速度">
                {props.speed}×
              </button>
              {props.voice !== null && (
                <button className={`step-ctl ${props.voice ? "is-on" : ""}`} onClick={props.onVoice} title={props.voice ? "关掉朗读" : props.dub ? `朗读字幕（配音：${props.dub}）` : "朗读字幕（画面等声音）"}>
                  {props.voice ? "🔊" : "🔈"}
                </button>
              )}
              <button className="step-ctl" onClick={props.onExport} disabled={props.exporting !== null} title={props.dub ? "导出 MP4（带配音，在本机生成）" : "导出 MP4（在本机生成）"}>
                {props.exporting === null ? "⬇" : typeof props.exporting === "string" ? props.exporting : `${Math.round(props.exporting * 100)}%`}
              </button>
            </div>
          )}

          {!props.collapsed && (
            <ol className="steps-list">
              {items.map((item, idx) => {
                const current = live ? !!item.active : mode !== "idle" && idx === activeIndex;
                const done = mode === "idle" || (live ? !item.active && idx < items.length - 1 : idx < activeIndex);
                const clickable = !live && props.hasReplayable;
                return (
                  <li
                    key={`${idx}-${item.say}`}
                    className={`steps-item ${current ? "is-current" : ""} ${done ? "is-done" : ""} ${clickable ? "is-clickable" : ""}`}
                    onClick={() => {
                      if (clickable) props.onSelectStep(idx);
                    }}
                  >
                    <span className="steps-dot">{current ? "●" : done ? "✓" : idx + 1}</span>
                    <span className="steps-text">{item.say || `步骤 ${idx + 1}`}</span>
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
