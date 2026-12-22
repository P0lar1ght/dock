// 回复里媒体文件的字节：经 `fs/read { raw }` 分块拉，拼成 Blob 给 <img> / <video> / <audio>。
// 本机、远程走同一条路（不另开端口），视频拖进度也不用再问 Dock。
//
// - 快进屏幕时才读；同一个文件（大小、修改时间都没变）只拉一次，几处共用一个 object URL。
// - 没人用的留着，合计超过 KEEP 就从最久没用的扔。
// - 太大的先问（AUTO），再大的不放进内存（MAX）。

import { useCallback, useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { useDockClient } from "../../dock/store";
import type { DockClient } from "../../dock/client";
import { mimeOf } from "../../components/markdown/media";
import { decodeBase64 } from "../file-preview/bytes";
import { pumpFile, type RawChunk } from "../file-preview/stream";
import { errorText } from "../file-preview/ui";

const MB = 1024 * 1024;
/** 不用问就读的大小。远程走隧道，小一些。 */
const AUTO = { local: 64 * MB, remote: 16 * MB };
const MAX = 512 * MB;
const KEEP = 256 * MB;

/** 读一个文件要的三样；`url` 是不经 Dock 的（data:、用户点过的外部地址）。 */
export type MediaTarget = { threadId: string; path: string; name: string } | { url: string; name: string };

export type MediaState =
  /** 还没滚到附近。 */
  | { kind: "idle" }
  | { kind: "loading"; loaded: number; total: number }
  | { kind: "ask"; size: number }
  /** `blob` 只有经 Dock 读的才有。 */
  | { kind: "ready"; url: string; blob: Blob | null }
  | { kind: "error"; message: string; missing: boolean };

interface Slot {
  key: string;
  refs: number;
  size: number;
  loaded: number;
  ready: { url: string; blob: Blob } | null;
  error: unknown;
  ctl: AbortController;
  listeners: Set<() => void>;
}

/** 插入顺序就是新旧顺序：用到就删了重插。 */
const slots = new Map<string, Slot>();

function trim() {
  let total = 0;
  for (const s of slots.values()) if (s.ready) total += s.size;
  for (const s of slots.values()) {
    if (total <= KEEP) return;
    if (s.refs > 0 || !s.ready) continue;
    URL.revokeObjectURL(s.ready.url);
    slots.delete(s.key);
    total -= s.size;
  }
}

function acquire(client: DockClient, threadId: string, path: string, stat: RawChunk): Slot {
  const key = [client.gatewayId ?? "local", threadId, path, stat.size, stat.modifiedMs].join("\0");
  const have = slots.get(key);
  if (have) {
    have.refs++;
    slots.delete(key);
    slots.set(key, have);
    return have;
  }
  const slot: Slot = { key, refs: 1, size: stat.size, loaded: 0, ready: null, error: null, ctl: new AbortController(), listeners: new Set() };
  slots.set(key, slot);
  const tell = () => slot.listeners.forEach((fn) => fn());
  const parts: Uint8Array<ArrayBuffer>[] = [];
  pumpFile({
    client,
    threadId,
    path,
    remote: client.gatewayId !== null,
    signal: slot.ctl.signal,
    onChunk: (c) => {
      const bytes = decodeBase64(c.data) as Uint8Array<ArrayBuffer>;
      parts.push(bytes);
      slot.loaded += bytes.length;
      tell();
    },
  })
    .then(() => {
      if (slot.ctl.signal.aborted) return;
      const blob = new Blob(parts, { type: mimeOf(path) });
      slot.ready = { url: URL.createObjectURL(blob), blob };
      trim();
    })
    .catch((e) => {
      // 坏的不留：点「重试」要真的再读一次。
      slot.error = e;
      if (slots.get(key) === slot) slots.delete(key);
    })
    .finally(tell);
  return slot;
}

function release(slot: Slot) {
  if (--slot.refs > 0) return;
  if (slot.ready) trim();
  else {
    slot.ctl.abort();
    if (slots.get(slot.key) === slot) slots.delete(slot.key);
  }
}

const isMissing = (message: string) => message.includes("没有这个路径") || message.includes("os error 2)");

/** 读元数据：只要 1 个字节，大小和修改时间跟着回来。 */
const statOf = (client: DockClient, threadId: string, path: string) =>
  client.call<RawChunk>("fs/read", { threadId, path, raw: true, offset: 0, length: 1 });

/** `active` 为假时不动（还没滚到附近）。`reload` 重读；问过大小的，点了也走它。 */
export function useMediaFile(target: MediaTarget, active: boolean): { state: MediaState; reload: () => void } {
  const client = useDockClient();
  const [state, setState] = useState<MediaState>({ kind: "idle" });
  const [round, setRound] = useState({ n: 0, big: false });
  const url = "url" in target ? target.url : null;
  const threadId = "url" in target ? "" : target.threadId;
  const path = "url" in target ? "" : target.path;

  useEffect(() => {
    if (!active) return;
    if (url !== null) {
      setState({ kind: "ready", url, blob: null });
      return;
    }
    let alive = true;
    let slot: Slot | null = null;
    const fail = (e: unknown) => {
      const message = errorText(e);
      setState({ kind: "error", message, missing: isMissing(message) });
    };
    const sync = () => {
      if (!alive || !slot) return;
      if (slot.ready) setState({ kind: "ready", ...slot.ready });
      else if (slot.error) fail(slot.error);
      else setState({ kind: "loading", loaded: slot.loaded, total: slot.size });
    };
    setState((s) => (s.kind === "ready" ? s : { kind: "loading", loaded: 0, total: 0 }));
    statOf(client, threadId, path)
      .then((stat) => {
        if (!alive) return;
        if (stat.size > MAX) return setState({ kind: "error", message: "文件太大，界面里放不下", missing: false });
        if (!round.big && stat.size > (client.gatewayId === null ? AUTO.local : AUTO.remote)) {
          return setState({ kind: "ask", size: stat.size });
        }
        slot = acquire(client, threadId, path, stat);
        slot.listeners.add(sync);
        sync();
      })
      .catch((e) => alive && fail(e));
    return () => {
      alive = false;
      if (!slot) return;
      slot.listeners.delete(sync);
      release(slot);
    };
  }, [active, client, url, threadId, path, round]);

  const reload = useCallback(() => setRound((r) => ({ n: r.n + 1, big: true })), []);
  return { state, reload };
}

/** 只读开头一截（表格预览）。 */
export async function readHead(client: DockClient, threadId: string, path: string, length: number): Promise<{ bytes: Uint8Array; size: number; eof: boolean }> {
  const c = await client.call<RawChunk>("fs/read", { threadId, path, raw: true, offset: 0, length });
  return { bytes: decodeBase64(c.data), size: c.size, eof: c.eof };
}

export { errorText, isMissing, statOf };

// ---- 尺寸 ----

export interface Size {
  w: number;
  h: number;
}

/** 量过的尺寸：再画同一张（切会话回来）时先留好位置，不跳。 */
const sizes = new Map<string, Size>();
export const keyOf = (t: MediaTarget) => ("url" in t ? t.url : `${t.threadId}\0${t.path}`);
export const knownSize = (t: MediaTarget) => sizes.get(keyOf(t)) ?? null;
export const rememberSize = (t: MediaTarget, size: Size) => void sizes.set(keyOf(t), size);

const MAX_HEIGHT = 480;
/** 按原尺寸画，高最多 480、宽不超过一栏；不靠 `<img>` 自己量，没解码时位置就是对的。 */
export const boxOf = ({ w, h }: Size) => ({ width: Math.min(w, (MAX_HEIGHT * w) / h), aspectRatio: `${w} / ${h}` });

/**
 * 先在后台解码，拿到尺寸再画：直接换上 `<img>` 的话，没解码的那一下高度是 0，
 * 占位 → 塌掉 → 撑开，正文跟着跳两次。`failed` = 不是能显示的图片。
 */
export function useDecoded(target: MediaTarget, url: string | null): { size: Size | null; failed: boolean } {
  const [result, setResult] = useState<{ url: string; size: Size | null } | null>(null);
  const key = keyOf(target);
  useEffect(() => {
    if (!url) return;
    let alive = true;
    const probe = new Image();
    probe.referrerPolicy = "no-referrer";
    probe.src = url;
    probe.decode().then(
      () => {
        // 没写尺寸的 SVG 有的浏览器量出 0：按 4:3 给它一块。
        const size = probe.naturalWidth && probe.naturalHeight ? { w: probe.naturalWidth, h: probe.naturalHeight } : { w: 640, h: 480 };
        sizes.set(key, size);
        if (alive) setResult({ url, size });
      },
      () => alive && setResult({ url, size: null }),
    );
    return () => {
      alive = false;
    };
  }, [key, url]);
  const mine = result && result.url === url ? result : null;
  return { size: mine?.size ?? null, failed: !!mine && !mine.size };
}

// ---- 滚动 ----

export function scrollerOf(el: Element | null): HTMLElement | null {
  for (let p = el?.parentElement ?? null; p; p = p.parentElement) {
    const { overflowY } = getComputedStyle(p);
    if (overflowY === "auto" || overflowY === "scroll") return p;
  }
  return null;
}

/**
 * 提前多远开始读：约两屏多。读出来会变高，要赶在它进屏幕之前变完——在屏幕上方变高有
 * {@link useHoldScroll} 补，进了屏幕再变，下面的字就被顶走了（远程一来一回几百毫秒）。
 */
const AHEAD = "2200px 0px";

/** 滚到附近就变真，之后一直是真。 */
export function useNear(ref: RefObject<HTMLElement | null>): boolean {
  const [near, setNear] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el || near) return;
    // rootMargin 只对指定的 root 有效：对话流是自己的滚动容器，不是视口。
    const io = new IntersectionObserver((es) => es.some((e) => e.isIntersecting) && setNear(true), {
      root: scrollerOf(el),
      rootMargin: AHEAD,
    });
    io.observe(el);
    return () => io.disconnect();
  }, [ref, near]);
  return near;
}

/**
 * 图读出来会变高。整块在屏幕上方时按高度差挪回去：往上翻历史时，正在看的字不被顶走
 * （对话流关了 overflow-anchor，见 dock-gui/AGENTS.md）。
 */
export function useHoldScroll(ref: RefObject<HTMLElement | null>) {
  const height = useRef<number | null>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const now = el.offsetHeight;
      const grew = height.current === null ? 0 : now - height.current;
      height.current = now;
      if (!grew) return;
      const scroller = scrollerOf(el);
      if (scroller && el.getBoundingClientRect().top < scroller.getBoundingClientRect().top) scroller.scrollTop += grew;
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [ref]);
}

// ---- 同一时间只放一个 ----

let playing: HTMLMediaElement | null = null;

/** 开始放了：把别处正在放的停掉。 */
export function tookOver(el: HTMLMediaElement) {
  if (playing && playing !== el) playing.pause();
  playing = el;
}
