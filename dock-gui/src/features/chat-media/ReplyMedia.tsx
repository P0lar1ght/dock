// 回复里 `![说明](路径)` 的总入口：认出每一条是什么、从哪来，交给对应的画法。
//
// 外部地址不自动加载：加载等于告诉对方「有人打开了」，而地址是模型写的——网页、文件里的
// 恶意内容能骗它把会话里的东西拼进地址带出去。点了才加载，只放行那一个地址，不按域名放行。

import { useContext, useMemo, useSyncExternalStore, type ReactNode } from "react";
import { Globe, ImageOff } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { PathLinkContext } from "../../components/markdown/pathLink";
import { parseMedia, type MediaItem, type ParsedMedia } from "../../components/markdown/media";
import type { ReplyMediaProps } from "../registry";
import type { MediaTarget } from "./load";
import { FileCard, TableCard } from "./FileCards";
import { Broken, Notice, SmallButton } from "./parts";
import { Gallery, InlinePicture, Picture, type Shot } from "./Picture";
import { AudioCard, Video } from "./Player";

// ---- 放行过的外部地址（整个窗口共用，关了就忘） ----

const allowed = new Set<string>();
const watchers = new Set<() => void>();
const watch = (fn: () => void) => {
  watchers.add(fn);
  return () => void watchers.delete(fn);
};
function allow(url: string) {
  allowed.add(url);
  watchers.forEach((fn) => fn());
}
const useAllowed = (url: string) => useSyncExternalStore(watch, () => allowed.has(url));

interface Entry extends ParsedMedia {
  alt: string;
  /** 能读的（盘上的文件、data:）；外部地址、不支持的是 `null`。 */
  target: MediaTarget | null;
  onOpen?: () => void;
}

const shotOf = (e: Entry, target: MediaTarget): Shot => ({ target, alt: e.alt, onOpen: e.onOpen });

/** 能直接画的一条。 */
function One({ entry, target }: { entry: Entry; target: MediaTarget }) {
  const { kind, alt, name, onOpen } = entry;
  if (kind === "image") return <Picture shot={shotOf(entry, target)} />;
  if (kind === "video") return <Video target={target} alt={alt} onOpen={onOpen} />;
  if (kind === "audio") return <AudioCard target={target} alt={alt} onOpen={onOpen} />;
  if ("url" in target || !onOpen) return null;
  const Card = kind === "table" ? TableCard : FileCard;
  return <Card threadId={target.threadId} path={target.path} name={name} alt={alt} onOpen={onOpen} />;
}

const REMOTE_NOUN = { image: "外部图片", video: "外部视频", audio: "外部音频", table: "外部文件", file: "外部文件" };

function RemoteBlock({ entry, url }: { entry: Entry; url: string }) {
  const ok = useAllowed(url);
  const playable = entry.kind === "image" || entry.kind === "video" || entry.kind === "audio";
  if (ok && playable) return <One entry={entry} target={{ url, name: entry.name }} />;
  return (
    <div className="my-4 first:mt-0 last:mb-0">
      <Notice
        icon={<Globe size={18} strokeWidth={1.6} />}
        title={`${entry.alt ? `${entry.alt} · ` : ""}${REMOTE_NOUN[entry.kind]}，还没加载`}
        detail={url}
        action={
          playable ? (
            <SmallButton onClick={() => allow(url)}>加载</SmallButton>
          ) : (
            <SmallButton onClick={() => void openUrl(url).catch(() => {})}>在浏览器打开</SmallButton>
          )
        }
      />
    </div>
  );
}

/** 行内 / 表格里的外部图：一枚小胶囊，点了才加载。 */
function RemoteInline({ entry, url, cell }: { entry: Entry; url: string; cell: boolean }) {
  const ok = useAllowed(url);
  if (ok && entry.kind === "image") return <InlinePicture shot={shotOf(entry, { url, name: entry.name })} cell={cell} />;
  return (
    <span
      role="button"
      tabIndex={0}
      title={`外部地址，点了才加载：${url}`}
      onClick={(e) => {
        e.preventDefault();
        allow(url);
      }}
      onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), allow(url))}
      className="motion-colors inline-flex max-w-full cursor-pointer items-center gap-1 rounded-md border border-dashed border-ink-5 px-1.5 align-text-bottom text-[0.82em] leading-[1.6] text-ink-3 hover:bg-hover hover:text-ink"
    >
      <Globe size={11} className="shrink-0" />
      <span className="truncate">{entry.alt || (entry.source.at === "remote" ? entry.source.host : entry.name)}</span>
    </span>
  );
}

export function ReplyMedia({ items, layout }: ReplyMediaProps) {
  const linker = useContext(PathLinkContext);
  const entries = useMemo<Entry[]>(
    () =>
      items.map((item: MediaItem) => {
        const parsed = parseMedia(item.src);
        const base = { ...parsed, alt: item.alt.trim(), target: null };
        if (parsed.source.at === "data") return { ...base, target: { url: parsed.source.url, name: parsed.name } };
        if (parsed.source.at !== "local" || !linker) return base;
        const path = linker.locate(parsed.source.path);
        if (!path) return base;
        return { ...base, target: { threadId: linker.threadId, path, name: parsed.name }, onOpen: () => linker.open({ path, line: null }) };
      }),
    [items, linker],
  );

  if (layout !== "block") {
    const cell = layout === "cell";
    return (
      <span className={cell && entries.length > 1 ? "flex flex-wrap gap-2" : undefined}>
        {entries.map((e, i) => {
          if (e.source.at === "remote") return <RemoteInline key={i} entry={e} url={e.source.url} cell={cell} />;
          if (e.kind === "image" && e.target) return <InlinePicture key={i} shot={shotOf(e, e.target)} cell={cell} />;
          return (
            <span
              key={i}
              role={e.onOpen ? "link" : undefined}
              tabIndex={e.onOpen ? 0 : undefined}
              onClick={e.onOpen}
              onKeyDown={(k) => k.key === "Enter" && e.onOpen?.()}
              className={e.onOpen ? "cursor-pointer text-accent underline decoration-accent/30 underline-offset-[3px] hover:decoration-accent" : "text-ink-3"}
            >
              {e.alt || e.name}
            </span>
          );
        })}
      </span>
    );
  }

  // 挨着的几张本地图并成一组；别的各画各的。
  const out: ReactNode[] = [];
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    const run: Shot[] = [];
    while (i < entries.length && entries[i].kind === "image" && entries[i].target) run.push(shotOf(entries[i], entries[i++].target!));
    if (run.length) i--;
    if (run.length > 1) out.push(<Gallery key={i} shots={run} />);
    else if (e.target) out.push(<One key={i} entry={e} target={e.target} />);
    else if (e.source.at === "remote") out.push(<RemoteBlock key={i} entry={e} url={e.source.url} />);
    else {
      // 这里没有会话可读（设置里的示例、插件的说明），或者地址不认。
      const why = e.source.at === "blocked" ? e.source.reason : "这里读不到会话里的文件";
      out.push(
        e.source.at === "blocked" ? (
          <Broken key={i} noun="file" missing={false} detail={`${e.alt || e.name || "（空）"} · ${why}`} />
        ) : (
          <Notice key={i} icon={<ImageOff size={18} strokeWidth={1.6} />} title={e.alt || e.name} detail={`${e.source.at === "local" ? e.source.path : e.name} · ${why}`} />
        ),
      );
    }
  }
  return <>{out}</>;
}
