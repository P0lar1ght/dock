// 视频和语音。视频用系统自带的控制条；语音自己画：播放键 + 波形 + 时间。
// 同一时间只放一个；视频滚出屏幕就停（全屏、画中画时不停）。

import { useEffect, useMemo, useRef, useState } from "react";
import { Pause, Play } from "lucide-react";
import { boxOf, knownSize, rememberSize, tookOver, useHoldScroll, useMediaFile, useNear, type MediaTarget } from "./load";
import { Broken, Caption, Waiting } from "./parts";

interface Props {
  target: MediaTarget;
  alt: string;
  onOpen?: () => void;
}

type WebKitVideo = HTMLVideoElement & { webkitDisplayingFullscreen?: boolean };

export function Video({ target, alt, onOpen, fill = false }: Props & { /** 文件面板里：占满。 */ fill?: boolean }) {
  const ref = useRef<HTMLElement>(null);
  const video = useRef<WebKitVideo>(null);
  const { state, reload } = useMediaFile(target, useNear(ref));
  const [broken, setBroken] = useState(false);
  // 读到元数据之前按 16:9 留位置。
  const [size, setSize] = useState(() => knownSize(target));
  useHoldScroll(ref);
  const url = state.kind === "ready" ? state.url : null;
  useEffect(() => setBroken(false), [url]);

  useEffect(() => {
    const el = video.current;
    if (!el) return;
    const io = new IntersectionObserver(([e]) => {
      const away = document.fullscreenElement === el || document.pictureInPictureElement === el || el.webkitDisplayingFullscreen;
      if (!e.isIntersecting && !away) el.pause();
    });
    io.observe(el);
    return () => io.disconnect();
  }, [url, broken]);

  return (
    <figure ref={ref} className={fill ? "flex min-h-0 flex-1 items-center justify-center" : "group/media my-4 first:mt-0 last:mb-0"}>
      {broken ? (
        <Broken noun="video" missing={false} detail={`${target.name} · 这种编码界面里放不了，可以在面板里用默认应用打开`} />
      ) : (
        !url && (
          <Waiting
            state={state}
            noun="video"
            name={target.name}
            reload={reload}
            box={size && !fill ? "max-w-full" : "aspect-video w-full"}
            style={size && !fill ? boxOf(size) : undefined}
          />
        )
      )}
      {url && !broken && (
        <video
          ref={video}
          // 从 1 毫秒处开始：WebKit 不放之前不画第一帧，跳一下就有了。
          src={`${url}#t=0.001`}
          aria-label={alt || target.name}
          controls
          playsInline
          preload="metadata"
          onPlay={(e) => tookOver(e.currentTarget)}
          onLoadedMetadata={(e) => {
            const { videoWidth: w, videoHeight: h } = e.currentTarget;
            if (!w || !h) return;
            rememberSize(target, { w, h });
            setSize({ w, h });
          }}
          onError={() => setBroken(true)}
          style={fill ? undefined : size ? boxOf(size) : { width: "100%", aspectRatio: "16 / 9" }}
          className={`enter-fade block max-w-full bg-black ${fill ? "max-h-full rounded-lg" : "h-auto rounded-xl"}`}
        />
      )}
      {url && !broken && !fill && <Caption text={alt} onOpen={onOpen} />}
    </figure>
  );
}

const BARS = 72;
const WAVE_MAX = 16 * 1024 * 1024;

/** 每一小段的最大音量，0–1；解不出来回 `null`（照样能放，只是没有波形）。 */
async function peaksOf(blob: Blob): Promise<number[] | null> {
  if (blob.size > WAVE_MAX) return null;
  try {
    const audio = await new OfflineAudioContext(1, 1, 44100).decodeAudioData(await blob.arrayBuffer());
    const data = audio.getChannelData(0);
    const step = Math.floor(data.length / BARS);
    if (!step) return null;
    const out = Array.from({ length: BARS }, (_, i) => {
      let max = 0;
      for (let j = i * step; j < (i + 1) * step; j += 16) max = Math.max(max, Math.abs(data[j]));
      return max;
    });
    const top = Math.max(...out);
    return top > 0 ? out.map((v) => v / top) : null;
  } catch {
    return null;
  }
}

const clock = (s: number) => (Number.isFinite(s) ? `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}` : "–:––");

export function AudioCard({ target, alt, onOpen }: Props) {
  const ref = useRef<HTMLElement>(null);
  const audio = useRef<HTMLAudioElement>(null);
  const { state, reload } = useMediaFile(target, useNear(ref));
  const [broken, setBroken] = useState(false);
  const [on, setOn] = useState(false);
  const [at, setAt] = useState(0);
  const [total, setTotal] = useState(NaN);
  const [peaks, setPeaks] = useState<number[] | null>(null);
  useHoldScroll(ref);
  const url = state.kind === "ready" ? state.url : null;
  const blob = state.kind === "ready" ? state.blob : null;

  useEffect(() => {
    setBroken(false);
    setPeaks(null);
    if (!blob) return;
    let alive = true;
    void peaksOf(blob).then((p) => alive && setPeaks(p));
    return () => {
      alive = false;
    };
  }, [url, blob]);

  const bars = useMemo(() => peaks ?? new Array<number>(BARS).fill(0.12), [peaks]);
  const done = Number.isFinite(total) && total > 0 ? at / total : 0;
  const name = alt || target.name;

  if (broken) return <Broken noun="audio" missing={false} detail={`${target.name} · 这种编码界面里放不了`} />;
  return (
    <figure ref={ref} className="group/media my-4 first:mt-0 last:mb-0">
      {!url && <Waiting state={state} noun="audio" name={target.name} reload={reload} box="h-[60px] w-full" />}
      {url && (
        <div className="md-surface flex items-center gap-3.5 rounded-xl border border-line px-3.5 py-2.5">
          <audio
            ref={audio}
            src={url}
            preload="metadata"
            onPlay={(e) => (tookOver(e.currentTarget), setOn(true))}
            onPause={() => setOn(false)}
            onTimeUpdate={(e) => setAt(e.currentTarget.currentTime)}
            onDurationChange={(e) => setTotal(e.currentTarget.duration)}
            onEnded={(e) => (e.currentTarget.currentTime = 0)}
            onError={() => setBroken(true)}
          />
          <button
            type="button"
            title={on ? "暂停" : "播放"}
            aria-label={`${on ? "暂停" : "播放"} ${name}`}
            onClick={() => (on ? audio.current?.pause() : void audio.current?.play().catch(() => {}))}
            className="flex size-9 shrink-0 items-center justify-center rounded-full bg-accent text-white transition-[filter] hover:brightness-110"
          >
            {on ? <Pause size={15} fill="currentColor" /> : <Play size={15} fill="currentColor" className="ml-0.5" />}
          </button>
          <div className="relative flex h-9 min-w-0 flex-1 items-center gap-[2px] rounded-md has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-accent">
            {bars.map((v, i) => (
              <span
                key={i}
                className={`min-w-px flex-1 rounded-full transition-[height] duration-[var(--dur-base)] ${(i + 0.5) / BARS <= done ? "bg-accent" : "bg-ink-5"}`}
                style={{ height: `${Math.max(9, v * 100)}%` }}
              />
            ))}
            <input
              type="range"
              min={0}
              max={Number.isFinite(total) ? total : 0}
              step={0.1}
              value={at}
              aria-label={`${name} 的进度`}
              aria-valuetext={clock(at)}
              onChange={(e) => {
                const t = Number(e.target.value);
                if (audio.current) audio.current.currentTime = t;
                setAt(t);
              }}
              className="absolute inset-0 size-full cursor-pointer opacity-0"
            />
          </div>
          <span className="shrink-0 text-[12px] tabular-nums text-ink-4">
            {clock(at)} / {clock(total)}
          </span>
        </div>
      )}
      {url && <Caption text={alt} onOpen={onOpen} />}
    </figure>
  );
}
