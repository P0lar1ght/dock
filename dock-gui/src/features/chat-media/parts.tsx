// 几种媒体卡共用的小件：说明行、占位（在读 / 太大先问 / 打不开）。

import { type CSSProperties, type ReactNode } from "react";
import { ImageOff } from "lucide-react";
import { formatSize } from "../file-preview/bytes";
import type { MediaState } from "./load";

const CARD = "enter-fade flex items-center gap-3.5 rounded-xl border border-dashed border-ink-5 bg-fill/50 px-4 py-3 text-[13px] leading-normal";

/** 一句话 + 一行小字 + 按钮的虚线卡：没加载、打不开都用它。 */
export function Notice({ icon, title, detail, action }: { icon: ReactNode; title: string; detail: string; action?: ReactNode }) {
  return (
    <div className={CARD}>
      <span className="shrink-0 text-ink-4">{icon}</span>
      <div className="min-w-0 flex-1">
        <div className="text-ink-2">{title}</div>
        <div className="line-clamp-2 text-[12px] text-ink-4 wrap-anywhere" title={detail}>
          {detail}
        </div>
      </div>
      {action}
    </div>
  );
}

export function SmallButton({ children, onClick }: { children: ReactNode; onClick: () => void }) {
  return (
    <button
      type="button"
      onClick={onClick}
      className="motion-colors shrink-0 rounded-lg border border-line-strong bg-pane px-3 py-1 text-[12.5px] text-ink-2 hover:bg-hover hover:text-ink"
    >
      {children}
    </button>
  );
}

const NOUN = { image: "这张图", video: "这段视频", audio: "这段音频", table: "这张表", file: "这个文件" };
export type Noun = keyof typeof NOUN;

export function Broken({ noun, detail, missing, onRetry }: { noun: Noun; detail: string; missing: boolean; onRetry?: () => void }) {
  return (
    <Notice
      icon={<ImageOff size={18} strokeWidth={1.6} />}
      title={missing ? `找不到${NOUN[noun]}` : `${NOUN[noun]}打不开`}
      detail={detail}
      action={onRetry && <SmallButton onClick={onRetry}>重试</SmallButton>}
    />
  );
}

/** 还没好的时候画什么；`box` / `style` 是占位的样子（尽量和画出来一样大）。 */
export function Waiting({
  state,
  noun,
  name,
  reload,
  box,
  style,
}: {
  state: MediaState;
  noun: Noun;
  name: string;
  reload: () => void;
  box: string;
  style?: CSSProperties;
}) {
  switch (state.kind) {
    case "error":
      return <Broken noun={noun} missing={state.missing} detail={state.missing ? name : `${name} · ${state.message}`} onRetry={reload} />;
    case "ask":
      return (
        <Notice
          icon={<ImageOff size={18} strokeWidth={1.6} />}
          title={`${name}（${formatSize(state.size)}）`}
          detail="文件比较大，点了再读"
          action={<SmallButton onClick={reload}>加载</SmallButton>}
        />
      );
    default: {
      const pct = state.kind === "loading" && state.total > 4 * 1024 * 1024 ? (state.loaded / state.total) * 100 : null;
      return (
        <div role="status" aria-label={`正在读 ${name}`} className={`skeleton relative overflow-hidden rounded-xl border border-line ${box}`} style={style}>
          {pct !== null && <div className="absolute inset-x-0 bottom-0 h-[3px] bg-accent transition-[width]" style={{ width: `${pct}%` }} />}
        </div>
      );
    }
  }
}

/** 图下面那一行：说明在左，「在面板打开」在右（指着或聚焦时才露出来）。 */
export function Caption({ text, onOpen, children }: { text: string; onOpen?: () => void; children?: ReactNode }) {
  if (!text && !onOpen && !children) return null;
  return (
    <figcaption className="mt-1.5 flex min-h-5 items-center gap-3 text-[12.5px] leading-5 text-ink-4">
      <span className="min-w-0 flex-1 wrap-anywhere">{text}</span>
      {children}
      {onOpen && (
        <button
          type="button"
          onClick={onOpen}
          className="motion-colors shrink-0 opacity-0 transition-opacity hover:text-accent focus-visible:opacity-100 group-hover/media:opacity-100 [@media(hover:none)]:opacity-100"
        >
          在面板打开
        </button>
      )}
    </figcaption>
  );
}
