// 工位上那块真画面从哪来：
// - 画布上的浏览器卡 / 桌面卡开着：直接用它那张（同一个会话的画面网关只推一路，不另开）；
// - 卡收着：工位自己开一路（ScreenFeed），只在看得见、正演到那一幕时开，全画布最多几路；
// - 都没有：退回工具结果里最近的一张截图。

import { useEffect, useRef, useState, useSyncExternalStore, type RefObject } from "react";
import { useBrowserView } from "../../../components/BrowserPanel";
import { gatewayStore } from "../../../dock/store";
import type { Shot } from "./now";

export type Side = "web" | "desk";
const keyOf = (host: string, sessionId: string, side: Side) => `${host}\n${sessionId}\n${side}`;

// ---- 谁手里有实时画面 ----

interface Offer {
  img: HTMLImageElement;
  /** 画布上能操作的那张卡（有它就不用另开）。 */
  card: boolean;
}
const offers = new Map<string, Offer[]>();
const listeners = new Set<() => void>();
const changed = () => listeners.forEach((fn) => fn());
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};

/** 把一张正在收帧的 `<img>` 交出来；`live` 变假（断了、让给别处）就收回。 */
export function useOffer(host: string, sessionId: string, side: Side, img: RefObject<HTMLImageElement | null>, live: boolean, card: boolean): void {
  useEffect(() => {
    const el = img.current;
    if (!live || !el) return;
    const key = keyOf(host, sessionId, side);
    const mine: Offer = { img: el, card };
    offers.set(key, [...(offers.get(key) ?? []), mine]);
    changed();
    return () => {
      const left = (offers.get(key) ?? []).filter((o) => o !== mine);
      if (left.length) offers.set(key, left);
      else offers.delete(key);
      changed();
    };
  }, [host, sessionId, side, img, live, card]);
}
export function liveScreen(host: string, sessionId: string, side: Side): HTMLImageElement | null {
  const list = offers.get(keyOf(host, sessionId, side)) ?? [];
  // 收过帧的才算；`complete` 不看：换下一帧的空当里旧的那帧照样画得出来。
  return [...list].reverse().find((o) => o.img.naturalWidth > 0)?.img ?? null;
}
const useHasCard = (host: string, sessionId: string, side: Side): boolean => useSyncExternalStore(subscribe, () => (offers.get(keyOf(host, sessionId, side)) ?? []).some((o) => o.card));

// ---- 桌面画面（桌面卡和工位共用） ----

/** 桌面的实时画面（desktop/view，和桌面面板同一个接口），帧直接写进 `<img>`。回收到第一帧没有。 */
export function useDesktopFrames(host: string, sessionId: string, img: RefObject<HTMLImageElement | null>): boolean {
  const [live, setLive] = useState(false);
  useEffect(() => {
    const client = gatewayStore(host)?.client;
    if (!client || !client.capabilities.desktopView) return;
    let alive = true;
    let viewId: string | null = null;
    let got = false;
    const off = client.onNotification((n) => {
      if (n.method !== "desktop/view/frame") return;
      const p = n.params as Record<string, unknown>;
      if (p.threadId !== sessionId || (viewId && p.viewId !== viewId)) return;
      if (img.current) img.current.src = `data:${typeof p.mime === "string" ? p.mime : "image/png"};base64,${p.data}`;
      if (!got) {
        got = true;
        setLive(true);
      }
    });
    client.call<{ viewId: string }>("desktop/view/open", { threadId: sessionId, maxDimension: 720 }).then(
      (r) => {
        if (!alive) client.call("desktop/view/close", { viewId: r.viewId }).catch(() => {});
        else viewId = r.viewId;
      },
      () => {},
    );
    return () => {
      alive = false;
      off();
      setLive(false);
      if (viewId) client.call("desktop/view/close", { viewId }).catch(() => {});
    };
  }, [host, sessionId, img]);
  return live;
}

// ---- 工位自己开的一路 ----

/** 全画布同时最多替工位开几路实时画面：别的停在最近一张截图上。 */
const FEEDS = 3;
const feeding = new Set<symbol>();

/** 看不见的一路画面。要包在 `GatewayScope` 里（浏览器那路连它那台）。 */
export function ScreenFeed({ host, sessionId, side }: { host: string; sessionId: string; side: Side }) {
  const card = useHasCard(host, sessionId, side);
  const [go, setGo] = useState(false);
  useEffect(() => {
    if (card) return;
    const me = Symbol();
    const take = () => {
      if (feeding.has(me) || feeding.size >= FEEDS) return;
      feeding.add(me);
      setGo(true);
    };
    take();
    // 满了就等别人放手。
    const timer = window.setInterval(take, 1500);
    return () => {
      window.clearInterval(timer);
      feeding.delete(me);
      setGo(false);
    };
  }, [card]);
  if (card || !go) return null;
  return side === "web" ? <WebFeed host={host} sessionId={sessionId} /> : <DeskFeed host={host} sessionId={sessionId} />;
}
const HIDDEN = "pointer-events-none absolute size-0 opacity-0";
function DeskFeed({ host, sessionId }: { host: string; sessionId: string }) {
  const img = useRef<HTMLImageElement>(null);
  const live = useDesktopFrames(host, sessionId, img);
  useOffer(host, sessionId, "desk", img, live, false);
  return <img ref={img} alt="" className={HIDDEN} />;
}
function WebFeed({ host, sessionId }: { host: string; sessionId: string }) {
  const v = useBrowserView(sessionId);
  useOffer(host, sessionId, "web", v.img, v.live && v.hasFrame, false);
  return <img ref={v.img} alt="" className={HIDDEN} />;
}

// ---- 截图 ----

const shots = new Map<string, HTMLImageElement | null>();
/** 工具结果里的一张截图：第一次要时去取，取到叫一声 `ready`。最多留 40 张。 */
export function shotImage(host: string, sessionId: string, shot: Shot, ready: () => void): HTMLImageElement | null {
  const key = `${host}\n${sessionId}\n${shot.itemId}\n${shot.index}`;
  const had = shots.get(key);
  if (had !== undefined) return had;
  shots.set(key, null);
  gatewayStore(host)
    ?.client.call<{ mimeType: string; data: string }>("item/image", { threadId: sessionId, itemId: shot.itemId, index: shot.index })
    .then(async (r) => {
      const img = new Image();
      img.src = `data:${r.mimeType};base64,${r.data}`;
      await img.decode();
      shots.set(key, img);
      for (const k of shots.keys()) {
        if (shots.size <= 40) break;
        shots.delete(k);
      }
      ready();
    })
    // 取不到（记录没了、断线）：先不画，过一阵再要。
    .catch(() => window.setTimeout(() => shots.delete(key), 5000));
  return null;
}
