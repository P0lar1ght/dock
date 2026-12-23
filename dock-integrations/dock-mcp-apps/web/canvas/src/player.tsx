// 播放讲解的界面：底部一条玻璃胶囊（章节分段的进度条、倍速、声音、影院、导出），不动鼠标一会儿就收起来；
// 字幕浮在画面下沿。手势和快捷键照 macOS 的播放器：空格播放、←→ 跳几秒、F 影院、Esc 退出。

import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";

export type PlayMode = "idle" | "playing" | "paused";
export const SPEEDS = [1, 1.25, 1.5, 2, 0.75] as const;
export interface Chapter { say: string; start: number; end: number; scene?: string }

const HIDE_AFTER = 2200;
export const clockText = (s: number) => `${Math.floor(Math.max(0, s) / 60)}:${String(Math.floor(Math.max(0, s) % 60)).padStart(2, "0")}`;

type IconName = "play" | "pause" | "back" | "forward" | "sound" | "mute" | "theater" | "exit" | "save" | "list" | "replay" | "close";
const PATHS: Record<IconName, string> = {
  play: "M7 4.6c0-1 1.1-1.6 2-1.1l11 6.9c.8.5.8 1.7 0 2.2L9 19.5c-.9.5-2-.1-2-1.1z",
  pause: "M7.2 4h2.6c.7 0 1.2.5 1.2 1.2v13.6c0 .7-.5 1.2-1.2 1.2H7.2C6.5 20 6 19.5 6 18.8V5.2C6 4.5 6.5 4 7.2 4zm7 0h2.6c.7 0 1.2.5 1.2 1.2v13.6c0 .7-.5 1.2-1.2 1.2h-2.6c-.7 0-1.2-.5-1.2-1.2V5.2c0-.7.5-1.2 1.2-1.2z",
  back: "M12.5 5V2.2L7.6 6.3l4.9 4V7.2a6.2 6.2 0 1 1-6.2 6.2H4.1A8.4 8.4 0 1 0 12.500 5z",
  forward: "M11.500 5V2.200l4.900 4.100-4.900 4V7.200a6.200 6.200 0 1 0 6.200 6.200h2.200A8.400 8.400 0 1 1 11.500 5z",
  sound: "M4 9.300c0-.6.4-1 1-1h2.600l4-3.500c.6-.5 1.500-.1 1.500.7v13c0 .8-.9 1.200-1.500.7l-4-3.500H5c-.6 0-1-.4-1-1zM16 8.300a5 5 0 0 1 0 7.400l-1-1.200a3.400 3.400 0 0 0 0-5zM18.300 5.700a8.600 8.600 0 0 1 0 12.600l-1.100-1.200a7 7 0 0 0 0-10.200z",
  mute: "M4 9.300c0-.6.4-1 1-1h2.600l4-3.500c.6-.5 1.500-.1 1.500.7v13c0 .8-.9 1.200-1.500.7l-4-3.500H5c-.6 0-1-.4-1-1zM16.100 9l2 2 2-2 1.100 1.100-2 2 2 2-1.100 1.100-2-2-2 2-1.100-1.100 2-2-2-2z",
  theater: "M4 9V5c0-.6.4-1 1-1h4v1.700H5.700V9zm11-5h4c.6 0 1 .4 1 1v4h-1.700V5.700H15zM5.700 15v3.300H9V20H5c-.6 0-1-.4-1-1v-4zm12.600 0H20v4c0 .6-.4 1-1 1h-4v-1.700h3.300z",
  exit: "M9 4v4c0 .6-.4 1-1 1H4V7.300h3.300V4zm6 0h1.700v3.300H20V9h-4c-.6 0-1-.4-1-1zM4 15h4c.6 0 1 .4 1 1v4H7.300v-3.300H4zm12 0h4v1.700h-3.300V20H15v-4c0-.6.4-1 1-1z",
  save: "M12.900 3.600v9l2.900-2.900 1.200 1.200-5 5-5-5 1.200-1.200 2.900 2.900v-9zM4.500 14.500h1.700v3.600c0 .1.100.2.200.2h11.200c.1 0 .2-.1.200-.2v-3.600h1.700v3.700c0 1-.8 1.800-1.800 1.800H6.300c-1 0-1.800-.8-1.800-1.800z",
  list: "M4 6h2v2H4zm4 .2h12v1.600H8zM4 11h2v2H4zm4 .2h12v1.600H8zM4 16h2v2H4zm4 .2h12v1.600H8z",
  replay: "M12 5V2.200L7.100 6.300l4.900 4V7.200a6.200 6.200 0 1 1-6.200 6.200H3.600A8.400 8.400 0 1 0 12 5z",
  close: "M6.200 5 12 10.800 17.800 5 19 6.200 13.200 12l5.800 5.800-1.200 1.200L12 13.200 6.200 19 5 17.800l5.800-5.800L5 6.200z",
};
const Icon = ({ name, size = 18 }: { name: IconName; size?: number }) => (
  <svg width={size} height={size} viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
    <path d={PATHS[name]} />
  </svg>
);
const Button = (p: { icon: IconName; label: string; onClick: () => void; on?: boolean; big?: boolean; disabled?: boolean }) => (
  <button type="button" className={`pl-btn${p.on ? " is-on" : ""}${p.big ? " is-big" : ""}`} title={p.label} aria-label={p.label} disabled={p.disabled} onClick={p.onClick}>
    <Icon name={p.icon} size={p.big ? 26 : 17} />
  </button>
);

/** 分章节的进度条：每一步一段，悬停给画面预览，按住拖到哪放到哪。 */
function Scrubber(p: { t: number; duration: number; chapters: readonly Chapter[]; onSeek: (t: number) => void; onScrub: (on: boolean) => void; thumb: (t: number, into: HTMLCanvasElement) => void }) {
  const bar = useRef<HTMLDivElement>(null);
  const pic = useRef<HTMLCanvasElement>(null);
  const [hover, setHover] = useState<{ x: number; t: number } | null>(null);
  const drag = useRef(false);
  const at = (ev: ReactPointerEvent) => {
    const r = bar.current!.getBoundingClientRect();
    const x = Math.max(0, Math.min(r.width, ev.clientX - r.left));
    return { x, t: (x / Math.max(1, r.width)) * p.duration };
  };
  const chapter = hover ? p.chapters.find((c, i) => hover.t < (p.chapters[i + 1]?.start ?? Infinity)) : null;
  const { thumb } = p;
  useEffect(() => {
    if (!hover || !pic.current) return;
    const id = window.requestAnimationFrame(() => pic.current && thumb(hover.t, pic.current));
    return () => window.cancelAnimationFrame(id);
  }, [hover, thumb]);
  const edges = p.chapters.map((c, i) => ({ a: i ? c.start : 0, b: p.chapters[i + 1]?.start ?? p.duration, cut: !!c.scene }));
  return (
    <div
      className="pl-scrub"
      ref={bar}
      role="slider"
      tabIndex={0}
      aria-label="播放位置"
      aria-valuemin={0}
      aria-valuemax={Math.round(p.duration)}
      aria-valuenow={Math.round(p.t)}
      aria-valuetext={clockText(p.t)}
      onPointerDown={(ev) => {
        ev.currentTarget.setPointerCapture(ev.pointerId);
        drag.current = true;
        p.onScrub(true);
        const h = at(ev);
        setHover(h);
        p.onSeek(h.t);
      }}
      onPointerMove={(ev) => {
        const h = at(ev);
        setHover(h);
        if (drag.current) p.onSeek(h.t);
      }}
      onPointerUp={() => {
        drag.current = false;
        p.onScrub(false);
      }}
      onPointerCancel={() => {
        drag.current = false;
        p.onScrub(false);
      }}
      onPointerLeave={() => !drag.current && setHover(null)}
    >
      <div className="pl-track">
        {edges.map((e, i) => (
          <span key={i} className={e.cut ? "is-scene" : ""} style={{ flexGrow: Math.max(0.01, e.b - e.a) }}>
            <i style={{ transform: `scaleX(${Math.max(0, Math.min(1, (p.t - e.a) / Math.max(0.01, e.b - e.a)))})` }} />
          </span>
        ))}
      </div>
      <b className="pl-knob" style={{ left: `${(p.t / Math.max(0.01, p.duration)) * 100}%` }} />
      {hover && (
        <div className="pl-peek" style={{ left: `clamp(104px, ${hover.x}px, calc(100% - 104px))` }}>
          <canvas ref={pic} width={384} height={216} />
          <span>{chapter?.say || "…"}</span>
          <em>{clockText(hover.t)}</em>
        </div>
      )}
    </div>
  );
}

export interface PlayerProps {
  mode: PlayMode;
  /** Agent 还在往下写：正在写第几步、写到哪了。 */
  writing: { step: number; say: string } | null;
  chapters: readonly Chapter[];
  step: number;
  caption: string | null;
  t: number;
  duration: number;
  speed: number;
  /** null = 没有朗读可用。 */
  voice: boolean | null;
  dub: string | null;
  waiting: boolean;
  /** 用户自己挪了视图。 */
  free: boolean;
  theater: boolean;
  exporting: number | string | null;
  onPlayPause: () => void;
  onSeek: (t: number) => void;
  onSkip: (d: number) => void;
  onReplay: () => void;
  onFinish: () => void;
  onSpeed: () => void;
  onVoice: () => void;
  onTheater: () => void;
  onExport: () => void;
  onRecenter: () => void;
  thumb: (t: number, into: HTMLCanvasElement) => void;
}

export function Player(p: PlayerProps) {
  const playing = p.mode === "playing" || p.mode === "paused";
  const [awake, setAwake] = useState(true);
  const [list, setList] = useState(false);
  const busy = useRef(false);
  const timer = useRef(0);
  const root = useRef<HTMLDivElement>(null);
  const mode = useRef(p.mode);
  mode.current = p.mode;
  const wake = useCallback(() => {
    setAwake(true);
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      if (mode.current === "playing" && !busy.current && !root.current?.querySelector(".pl-bar:hover")) setAwake(false);
    }, HIDE_AFTER);
  }, []);
  useEffect(() => {
    wake();
    const board = root.current?.parentElement;
    board?.addEventListener("pointermove", wake, { passive: true });
    return () => {
      board?.removeEventListener("pointermove", wake);
      window.clearTimeout(timer.current);
    };
  }, [wake, p.mode, list]);
  const keys = useRef(p);
  keys.current = p;
  useEffect(() => {
    if (!playing) return;
    const onKey = (ev: KeyboardEvent) => {
      if (ev.metaKey || ev.ctrlKey || ev.altKey || (ev.target as HTMLElement | null)?.closest?.("input, textarea, [contenteditable]")) return;
      const k = keys.current;
      const act: Record<string, () => void> = {
        " ": k.onPlayPause, k: k.onPlayPause, ArrowLeft: () => k.onSkip(-5), ArrowRight: () => k.onSkip(5), f: k.onTheater, m: k.onVoice, Escape: () => (k.theater ? k.onTheater() : k.onFinish()),
      };
      const hit = act[ev.key] ?? act[ev.key.toLowerCase()];
      if (!hit) return;
      ev.preventDefault();
      ev.stopPropagation();
      hit();
      wake();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [playing, wake]);

  const exporting = p.exporting === null ? null : typeof p.exporting === "string" ? p.exporting : `正在导出 ${Math.round(p.exporting * 100)}%`;
  const live = p.writing && (
    <div className="pl-live" role="status">
      <i />
      <span>正在写第 {p.writing.step} 步</span>
      {p.writing.say && <b>{p.writing.say}</b>}
    </div>
  );
  if (!playing && live) return <div ref={root}>{live}</div>;
  if (!p.chapters.length) return null;
  if (!playing)
    return (
      <div className="pl-pill" ref={root}>
        <button type="button" className="pl-again" onClick={p.onReplay} title="播放讲解">
          <Icon name="play" size={13} />
          <span>播放讲解</span>
          <em>{p.duration ? clockText(p.duration) : `${p.chapters.length} 步`}</em>
        </button>
        <button type="button" className="pl-btn" onClick={p.onExport} disabled={p.exporting !== null} title="导出视频" aria-label="导出视频">
          {exporting ? <small>{exporting}</small> : <Icon name="save" size={15} />}
        </button>
      </div>
    );
  const shown = awake || p.mode === "paused" || list || p.exporting !== null;
  return (
    <div className={`pl-root${shown ? " is-awake" : ""}`} ref={root}>
      {live}
      {p.caption && !p.free && <div className="pl-caption" key={p.caption}>{p.caption.replace(/[，。,.、；;：:]+$/, "")}</div>}
      {p.free && (
        <button type="button" className="pl-recenter" onClick={p.onRecenter}>
          回到镜头
        </button>
      )}
      <div className="pl-bar" onPointerLeave={wake}>
        {list && (
          <ol className="pl-list">
            {p.chapters.map((c, i) => (
              <li key={i}>
                {c.scene && <h4>{c.scene}</h4>}
                <button type="button" className={i === p.step ? "is-now" : ""} onClick={() => p.onSeek(c.start)}>
                  <em>{clockText(c.start)}</em>
                  <span>{c.say || `第 ${i + 1} 步`}</span>
                </button>
              </li>
            ))}
          </ol>
        )}
        <div className="pl-row">
          <div className="pl-side">
            {p.voice !== null && <Button icon={p.voice ? "sound" : "mute"} on={p.voice} label={p.voice ? "关掉声音（M）" : p.dub ? `打开声音：配音、音效和配乐（M）· ${p.dub}` : "打开声音：朗读、音效和配乐（M）"} onClick={p.onVoice} />}
            <button type="button" className="pl-btn pl-speed" onClick={p.onSpeed} title="播放速度" aria-label={`播放速度 ${p.speed} 倍`}>
              {p.speed}×
            </button>
          </div>
          <div className="pl-main">
            <Button icon="back" label="后退 5 秒（←）" onClick={() => p.onSkip(-5)} />
            <Button big icon={p.mode === "playing" ? "pause" : "play"} label={p.mode === "playing" ? "暂停（空格）" : "播放（空格）"} onClick={p.onPlayPause} />
            <Button icon="forward" label="前进 5 秒（→）" onClick={() => p.onSkip(5)} />
          </div>
          <div className="pl-side is-end">
            <Button icon="list" on={list} label="章节" onClick={() => setList((v) => !v)} />
            <Button icon="save" label={exporting ?? "导出视频"} disabled={p.exporting !== null} onClick={p.onExport} />
            <Button icon={p.theater ? "exit" : "theater"} label={p.theater ? "退出影院（F）" : "影院（F）"} onClick={p.onTheater} />
            <Button icon="close" label="回到画布（Esc）" onClick={p.onFinish} />
          </div>
        </div>
        <div className="pl-row pl-seek">
          <em>{clockText(p.t)}</em>
          <Scrubber t={p.t} duration={p.duration} chapters={p.chapters} thumb={p.thumb} onSeek={p.onSeek} onScrub={(on) => (busy.current = on)} />
          {p.writing && <i className="pl-more" />}
          <em>{exporting ?? (p.waiting ? "配音中…" : p.writing ? "在写…" : `−${clockText(p.duration - p.t)}`)}</em>
        </div>
      </div>
    </div>
  );
}

const GLASS = `background: var(--pl-glass); -webkit-backdrop-filter: blur(30px) saturate(1.9); backdrop-filter: blur(30px) saturate(1.9);
  box-shadow: 0 0 0 0.5px var(--pl-edge), inset 0 0.5px 0 var(--pl-shine), 0 12px 36px rgba(0,0,0,0.2), 0 2px 8px rgba(0,0,0,0.08);`;
export const PLAYER_CSS = `
[data-theme] { --pl-solid: rgba(252,252,253,0.94); --pl-glass: rgba(252,252,253,0.66); --pl-edge: rgba(0,0,0,0.16); --pl-shine: rgba(255,255,255,0.9); --pl-ink: rgba(0,0,0,0.82); --pl-dim: rgba(0,0,0,0.5);
  --pl-fill: rgba(0,0,0,0.08); --pl-track: rgba(0,0,0,0.16); --pl-now: rgba(0,0,0,0.78); --pl-ease: cubic-bezier(0.32,0.72,0,1); }
[data-theme="dark"] { --pl-solid: rgba(38,38,42,0.95); --pl-glass: rgba(38,38,42,0.8); --pl-edge: rgba(0,0,0,0.6); --pl-shine: rgba(255,255,255,0.18); --pl-ink: rgba(255,255,255,0.92); --pl-dim: rgba(255,255,255,0.55);
  --pl-fill: rgba(255,255,255,0.12); --pl-track: rgba(255,255,255,0.2); --pl-now: rgba(255,255,255,0.92); }
.pl-root { position: absolute; inset: 0; z-index: 20; pointer-events: none; font: 12px/1.3 var(--font-sans, -apple-system, BlinkMacSystemFont, "PingFang SC", sans-serif); color: var(--pl-ink); }
.pl-bar { position: absolute; left: 50%; bottom: 18px; width: min(560px, calc(100% - 28px)); box-sizing: border-box; padding: 8px 14px 9px; border-radius: 20px;
  transform: translate(-50%, 14px) scale(0.98); opacity: 0; pointer-events: none; transition: transform 360ms var(--pl-ease), opacity 220ms ease; ${GLASS} }
.pl-root.is-awake .pl-bar { transform: translate(-50%, 0) scale(1); opacity: 1; pointer-events: auto; }
.pl-row { display: flex; align-items: center; gap: 8px; }
.pl-side { flex: 1; display: flex; align-items: center; gap: 2px; }
.pl-side.is-end { justify-content: flex-end; }
.pl-main { display: flex; align-items: center; gap: 6px; }
.pl-btn { display: inline-grid; place-items: center; min-width: 28px; height: 28px; padding: 0 5px; border: 0; border-radius: 8px; background: none; color: var(--pl-ink); cursor: default;
  transition: background 120ms ease, transform 160ms var(--pl-ease), opacity 120ms ease; }
.pl-btn:hover:not(:disabled) { background: var(--pl-fill); }
.pl-btn:active:not(:disabled) { transform: scale(0.9); }
.pl-btn:disabled { opacity: 0.35; }
.pl-btn.is-big { min-width: 40px; height: 36px; border-radius: 12px; }
.pl-btn.is-on { color: #0a7aff; }
.pl-btn small { font: 500 11px/1 inherit; color: var(--pl-dim); font-variant-numeric: tabular-nums; }
.pl-speed { font: 600 12px/1 var(--font-sans, -apple-system, sans-serif); font-variant-numeric: tabular-nums; }
.pl-btn:focus-visible, .pl-scrub:focus-visible, .pl-again:focus-visible, .pl-list button:focus-visible { outline: 2.5px solid rgba(10,122,255,0.65); outline-offset: 1px; }
.pl-seek { margin-top: 3px; }
.pl-seek em { flex-shrink: 0; min-width: 34px; font-style: normal; font-size: 11px; color: var(--pl-dim); font-variant-numeric: tabular-nums; }
.pl-seek em:last-child { text-align: right; }
.pl-scrub { position: relative; flex: 1; height: 18px; border-radius: 6px; outline: none; touch-action: none; cursor: default; }
.pl-track { position: absolute; left: 0; right: 0; top: 6.500px; height: 5px; display: flex; gap: 2px; transition: height 140ms ease, top 140ms ease; }
.pl-scrub:hover .pl-track { top: 5.500px; height: 7px; }
.pl-track span { flex: 1 1 0; min-width: 0; overflow: hidden; background: var(--pl-track); border-radius: 1.500px; }
.pl-more { flex: 0 0 44px; height: 5px; margin-left: -6px; border-radius: 1.500px 4px 4px 1.500px; background: linear-gradient(90deg, var(--pl-track), var(--pl-fill), var(--pl-track)); background-size: 200% 100%; animation: pl-more 1.6s linear infinite; }
@keyframes pl-more { to { background-position: -200% 0; } }
.pl-track span.is-scene:not(:first-child) { margin-left: 3px; }
.pl-track span:first-child { border-radius: 4px 1.500px 1.500px 4px; }
.pl-track span:last-child { border-radius: 1.500px 4px 4px 1.500px; }
.pl-track i { display: block; height: 100%; background: var(--pl-now); transform-origin: 0 50%; }
.pl-knob { position: absolute; top: 2px; width: 14px; height: 14px; margin-left: -7px; border-radius: 50%; background: #fff; box-shadow: 0 0 0 0.5px rgba(0,0,0,0.2), 0 1px 4px rgba(0,0,0,0.3);
  transform: scale(0.8); transition: transform 160ms var(--pl-ease); pointer-events: none; }
.pl-scrub:hover .pl-knob { transform: scale(1.1); }
.pl-peek { position: absolute; bottom: 84px; width: 196px; margin-left: -98px; padding: 5px; box-sizing: border-box; border-radius: 13px; display: flex; flex-direction: column; gap: 4px; pointer-events: none; animation: pl-in 160ms var(--pl-ease); ${GLASS} background: var(--pl-solid); }
.pl-peek canvas { width: 100%; border-radius: 9px; display: block; }
.pl-peek span { padding: 0 5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pl-peek em { position: absolute; right: 10px; top: 10px; padding: 1px 6px; border-radius: 6px; background: rgba(0,0,0,0.55); color: #fff; font: 500 10.500px/1.500 inherit; font-style: normal; font-variant-numeric: tabular-nums; }
.pl-list { margin: 0 -6px 6px; padding: 4px; list-style: none; max-height: min(300px, 44vh); overflow-y: auto; animation: pl-in 200ms var(--pl-ease); border-bottom: 0.5px solid var(--pl-track); }
.pl-list h4 { margin: 8px 9px 3px; font: 600 11px/1.3 inherit; font-size: 11px; color: var(--pl-dim); }
.pl-list button { display: flex; gap: 9px; width: 100%; padding: 5px 9px; border: 0; border-radius: 8px; background: none; color: inherit; font: inherit; text-align: left; cursor: default; }
.pl-list button:hover { background: var(--pl-fill); }
.pl-list button.is-now { background: #0a7aff; color: #fff; }
.pl-list button em { flex-shrink: 0; width: 30px; font-style: normal; font-variant-numeric: tabular-nums; opacity: 0.6; }
.pl-list button span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.pl-caption { position: absolute; left: 50%; bottom: 22px; transform: translateX(-50%); max-width: min(760px, calc(100% - 60px)); padding: 6px 15px; border-radius: 12px; background: rgba(24,24,28,0.8); color: #fff;
  font: 600 clamp(14px, 1.5vw, 21px)/1.42 var(--font-sans, -apple-system, "PingFang SC", sans-serif); text-align: center; text-wrap: balance; transition: bottom 360ms var(--pl-ease); }
.pl-root.is-awake .pl-caption { bottom: 108px; }
.pl-recenter { position: absolute; left: 50%; top: 16px; transform: translateX(-50%); height: 28px; padding: 0 13px; border: 0; border-radius: 999px; color: var(--pl-ink); font: 500 12px/28px inherit; font-size: 12px; pointer-events: auto; animation: pl-in 220ms var(--pl-ease); ${GLASS} }
.pl-pill { position: absolute; left: 50%; bottom: 16px; transform: translateX(-50%); z-index: 20; display: flex; align-items: center; gap: 2px; height: 34px; padding: 0 5px; border-radius: 999px; color: var(--pl-ink);
  font: 12px/1 var(--font-sans, -apple-system, "PingFang SC", sans-serif); animation: pl-in 300ms var(--pl-ease); ${GLASS} }
.pl-again { display: flex; align-items: center; gap: 6px; height: 26px; padding: 0 9px 0 10px; border: 0; border-radius: 999px; background: none; color: inherit; font: 600 12px/1 inherit; font-size: 12px; cursor: default; transition: background 120ms ease, transform 160ms var(--pl-ease); }
.pl-again:hover { background: var(--pl-fill); }
.pl-again:active { transform: scale(0.96); }
.pl-again em { font-style: normal; font-weight: 400; color: var(--pl-dim); font-variant-numeric: tabular-nums; }
.pl-live { position: absolute; left: 50%; bottom: 18px; transform: translateX(-50%); z-index: 20; display: flex; align-items: center; gap: 7px; max-width: min(620px, calc(100% - 40px)); box-sizing: border-box; padding: 8px 15px; border-radius: 999px; color: var(--pl-ink);
  font: 12.500px/1.300 var(--font-sans, -apple-system, "PingFang SC", sans-serif); animation: pl-in 260ms var(--pl-ease); ${GLASS} }
.pl-root .pl-live { bottom: auto; top: 14px; }
.pl-live i { flex-shrink: 0; width: 7px; height: 7px; border-radius: 50%; background: #0a7aff; animation: pl-beat 1.200s ease-in-out infinite; }
.pl-live span { flex-shrink: 0; color: var(--pl-dim); }
.pl-live b { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 500; }
@keyframes pl-in { from { opacity: 0; scale: 0.96; } }
@keyframes pl-beat { 50% { opacity: 0.35; scale: 0.7; } }
.dock-board.is-playing .layer-ui__wrapper, .dock-board.is-playing .App-menu, .dock-board.is-playing .layer-ui__wrapper__footer { opacity: 0; pointer-events: none !important; }
.dock-board .layer-ui__wrapper { transition: opacity 240ms ease; }
.dock-board.is-playing .layer-ui__wrapper * { pointer-events: none !important; }
.dock-board.is-playing .App-bottom-bar { opacity: 0; pointer-events: none; }
.dock-board:has(.App-bottom-bar) .pl-pill { bottom: 84px; }
.excalidraw canvas.dock-stage { filter: none !important; }
.dock-theater .tabs-bar { display: none; }
@media (prefers-reduced-motion: reduce) { .pl-bar, .pl-caption, .pl-btn, .pl-knob, .pl-again { transition-duration: 1ms; } .pl-peek, .pl-pill, .pl-live, .pl-list, .pl-recenter, .pl-live i, .pl-more { animation: none; } }
@media (max-width: 460px) { .pl-bar { padding: 6px 9px 7px; } .pl-main { gap: 0; } .pl-btn { min-width: 25px; padding: 0 3px; } .pl-side { gap: 0; } }
`;
