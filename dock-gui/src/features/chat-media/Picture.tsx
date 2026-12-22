// 图：单张、一组（一大两小，多的收在「+N」里）、行内 / 表格里的小图。点了看大图。
// 动图点一下停住（盖上当前帧），再点继续；系统开了「减弱动态效果」时一开始就停着。

import { useCallback, useRef, useState } from "react";
import { ImageOff, Maximize2, Pause, Play } from "lucide-react";
import { ImageViewer, type ViewerNav } from "../../components/ImageViewer";
import { extOf } from "../../components/markdown/media";
import { boxOf, knownSize, useDecoded, useHoldScroll, useMediaFile, useNear, type MediaTarget } from "./load";
import { Broken, Caption, Waiting } from "./parts";

export interface Shot {
  target: MediaTarget;
  /** 说明；没写就空着。 */
  alt: string;
  onOpen?: () => void;
}

const title = (s: Shot) => s.alt || s.target.name;

/** 一组图的大图：翻到哪张读哪张。 */
function Viewer({ shots, at, go, onClose }: { shots: Shot[]; at: number; go: (delta: number) => void; onClose: () => void }) {
  const shot = shots[at];
  const { state } = useMediaFile(shot.target, true);
  const nav: ViewerNav = { index: at, total: shots.length, go };
  const failed = state.kind === "error" ? `（打不开：${state.message}）` : "";
  return <ImageViewer url={state.kind === "ready" ? state.url : null} caption={title(shot) + failed} onClose={onClose} nav={nav} />;
}

function useViewer(shots: Shot[]) {
  const [at, setAt] = useState<number | null>(null);
  const total = shots.length;
  const go = useCallback((d: number) => setAt((i) => (i === null ? i : (i + d + total) % total)), [total]);
  const close = useCallback(() => setAt(null), []);
  return { open: setAt, viewer: at === null ? null : <Viewer shots={shots} at={at} go={go} onClose={close} /> };
}

const isAnimated = (name: string) => extOf(name) === "gif";

export function Picture({ shot }: { shot: Shot }) {
  const ref = useRef<HTMLElement>(null);
  const img = useRef<HTMLImageElement>(null);
  const frame = useRef<HTMLCanvasElement>(null);
  const { state, reload } = useMediaFile(shot.target, useNear(ref));
  const { open, viewer } = useViewer([shot]);
  const gif = isAnimated(shot.target.name);
  const [still, setStill] = useState(false);
  const url = state.kind === "ready" ? state.url : null;
  const { size, failed } = useDecoded(shot.target, url);
  const known = size ?? knownSize(shot.target);
  useHoldScroll(ref);

  const freeze = () => {
    const el = img.current;
    const c = frame.current;
    if (!el || !c || !el.naturalWidth) return;
    c.width = el.naturalWidth;
    c.height = el.naturalHeight;
    c.getContext("2d")?.drawImage(el, 0, 0);
    setStill(true);
  };

  return (
    <figure ref={ref} className="group/media my-4 first:mt-0 last:mb-0">
      {failed ? (
        <Broken noun="image" missing={false} detail={`${shot.target.name} · 不是能显示的图片`} onRetry={reload} />
      ) : (
        !size && (
          <Waiting
            state={state}
            noun="image"
            name={shot.target.name}
            reload={reload}
            box={known ? "max-w-full" : "h-[220px] w-full max-w-[420px]"}
            style={known ? boxOf(known) : undefined}
          />
        )
      )}
      {url && size && (
        <div className="relative w-fit max-w-full">
          <button
            type="button"
            title={gif ? (still ? "继续播放" : "停住") : "看大图"}
            aria-label={`${title(shot)}，${gif ? (still ? "继续播放" : "停住") : "看大图"}`}
            onClick={() => (gif ? (still ? setStill(false) : freeze()) : open(0))}
            className={`relative block max-w-full overflow-hidden rounded-xl border border-line ${gif ? "cursor-pointer" : "cursor-zoom-in"}`}
          >
            <img
              ref={img}
              src={url}
              alt={shot.alt}
              referrerPolicy="no-referrer"
              onLoad={() => gif && window.matchMedia("(prefers-reduced-motion: reduce)").matches && freeze()}
              style={boxOf(size)}
              // 透明底的图按白底看：图表、示意图多半是照着白底画的。
              className="theme-keep enter-fade block h-auto max-w-full bg-white object-contain"
            />
            <canvas ref={frame} hidden={!still} className="absolute inset-0 size-full object-contain" />
            {still && (
              <span className="absolute left-2.5 top-2.5 flex items-center gap-1 rounded-md bg-black/60 px-2 py-0.5 text-[11.5px] text-white">
                <Pause size={11} /> 已停住
              </span>
            )}
          </button>
          {gif && (
            <button
              type="button"
              title="看大图"
              aria-label={`${title(shot)}，看大图`}
              onClick={() => open(0)}
              className="absolute right-2.5 top-2.5 flex size-7 items-center justify-center rounded-md bg-black/60 text-white opacity-0 transition-opacity focus-visible:opacity-100 group-hover/media:opacity-100 [@media(hover:none)]:opacity-100"
            >
              <Maximize2 size={13} />
            </button>
          )}
        </div>
      )}
      {size && <Caption text={shot.alt} onOpen={shot.onOpen} />}
      {viewer}
    </figure>
  );
}

/** 一组里的一格；`more` 是后面还收着几张。 */
function Tile({ shot, active, more, onView, className = "" }: { shot: Shot; active: boolean; more: number; onView: () => void; className?: string }) {
  const { state, reload } = useMediaFile(shot.target, active);
  const [broken, setBroken] = useState(false);
  const bad = broken || state.kind === "error";
  return (
    <button
      type="button"
      title={bad ? `${title(shot)}（打不开，点了重试）` : title(shot)}
      onClick={() => {
        if (state.kind === "error" || state.kind === "ask") reload();
        else onView();
      }}
      className={`group/tile relative min-h-0 min-w-0 overflow-hidden rounded-[10px] border border-line ${className}`}
    >
      {state.kind === "ready" && !broken ? (
        <img
          src={state.url}
          alt={title(shot)}
          referrerPolicy="no-referrer"
          onError={() => setBroken(true)}
          className="theme-keep enter-fade size-full bg-white object-cover object-left-top transition-[scale] duration-[var(--dur-base)] group-hover/tile:scale-[1.02]"
        />
      ) : bad || state.kind === "ask" ? (
        <span className="flex size-full flex-col items-center justify-center gap-1.5 bg-fill/60 px-3 text-[12px] text-ink-3">
          {bad ? <ImageOff size={18} strokeWidth={1.6} /> : <Play size={16} />}
          <span className="max-w-full truncate">{bad ? "打不开" : "图很大，点了再读"}</span>
        </span>
      ) : (
        <span className="skeleton block size-full" />
      )}
      {more > 0 && <span className="absolute inset-0 flex items-center justify-center bg-black/50 text-[17px] font-semibold text-white">+{more}</span>}
    </button>
  );
}

export function Gallery({ shots }: { shots: Shot[] }) {
  const ref = useRef<HTMLElement>(null);
  const near = useNear(ref);
  const { open, viewer } = useViewer(shots);
  const shown = shots.slice(0, 3);
  return (
    <figure ref={ref} className="my-4 first:mt-0 last:mb-0">
      <div className={`grid gap-1.5 ${shown.length === 2 ? "aspect-[2.7] grid-cols-2" : "aspect-[2.4] grid-cols-[2fr_1fr] grid-rows-2"}`}>
        {shown.map((s, i) => (
          <Tile
            key={i}
            shot={s}
            active={near}
            more={i === 2 ? shots.length - 3 : 0}
            onView={() => open(i)}
            className={shown.length === 3 && i === 0 ? "row-span-2" : ""}
          />
        ))}
      </div>
      <Caption text={shots.map(title).join(" · ")} />
      {viewer}
    </figure>
  );
}

/** 夹在字里的、表格一格里的。可能套在链接里：点图不跳走。 */
export function InlinePicture({ shot, cell }: { shot: Shot; cell: boolean }) {
  const ref = useRef<HTMLSpanElement>(null);
  const { state } = useMediaFile(shot.target, useNear(ref));
  const { open, viewer } = useViewer([shot]);
  const [broken, setBroken] = useState(false);
  const bad = broken || state.kind === "error" || state.kind === "ask";
  return (
    <span ref={ref} className={cell ? "block" : "inline-block align-text-bottom"}>
      {state.kind === "ready" && !broken ? (
        <img
          src={state.url}
          alt={shot.alt}
          title={title(shot)}
          referrerPolicy="no-referrer"
          role="button"
          tabIndex={0}
          onError={() => setBroken(true)}
          onClick={(e) => {
            e.preventDefault();
            open(0);
          }}
          onKeyDown={(e) => e.key === "Enter" && open(0)}
          className={`enter-fade w-auto max-w-full cursor-zoom-in ${cell ? "max-h-[180px] rounded-md" : "max-h-[1.6em] rounded-[3px]"}`}
        />
      ) : (
        <span title={state.kind === "error" ? state.message : undefined} className={bad ? "text-ink-4" : "text-ink-3"}>
          {bad ? `${title(shot)}（打不开）` : title(shot)}
        </span>
      )}
      {viewer}
    </span>
  );
}
