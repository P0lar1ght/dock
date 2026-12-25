// 工位上那块真画面从哪来：
// - 别处正开着这个会话的画面（画布卡片、右侧面板、经典界面）：直接借它那一张画，不另开、不去抢（dock/viewLease.ts）；
// - 没人开：工位自己开一路（ScreenFeed），只在看得见、正演到那一幕时开，全画布最多几路；
// - 都没有：退回工具结果里最近的一张截图。

import { useEffect, useRef, useState, type RefObject } from "react";
import { useBrowserView } from "../../../components/BrowserPanel";
import { gatewayStore } from "../../../dock/store";
import { deskKey, sharedScreen, useOffer, useTaken, useViewLease } from "../../../dock/viewLease";
import type { Shot } from "./now";

export type Side = "web" | "desk";
const clientOf = (host: string) => gatewayStore(host)?.client ?? null;
const keyOf = (sessionId: string, side: Side) => (side === "web" ? sessionId : deskKey(sessionId));
export const liveScreen = (host: string, sessionId: string, side: Side): HTMLImageElement | null => sharedScreen(clientOf(host), keyOf(sessionId, side));

// ---- 桌面画面（桌面卡和工位共用） ----

/** 桌面的实时画面（desktop/view，和桌面面板同一个接口），帧直接写进 `<img>`。回收到第一帧没有。 */
export function useDesktopFrames(host: string, sessionId: string, img: RefObject<HTMLImageElement | null>, background = false): boolean {
  const [live, setLive] = useState(false);
  const client = clientOf(host);
  const held = useViewLease(client, deskKey(sessionId), background);
  useEffect(() => {
    if (!held || !client || !client.capabilities.desktopView) return;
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
  }, [client, held, sessionId, img]);
  useOffer(client, deskKey(sessionId), img, live, background);
  return live;
}

// ---- 工位自己开的一路 ----

/** 全画布同时最多替工位开几路实时画面：别的停在最近一张截图上。 */
const FEEDS = 3;
const feeding = new Set<symbol>();

/** 看不见的一路画面。要包在 `GatewayScope` 里（浏览器那路连它那台）。 */
export function ScreenFeed({ host, sessionId, side }: { host: string; sessionId: string; side: Side }) {
  const taken = useTaken(clientOf(host), keyOf(sessionId, side));
  const [go, setGo] = useState(false);
  useEffect(() => {
    if (taken) return;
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
  }, [taken]);
  if (taken || !go) return null;
  return side === "web" ? <WebFeed sessionId={sessionId} /> : <DeskFeed host={host} sessionId={sessionId} />;
}
const HIDDEN = "pointer-events-none absolute size-0 opacity-0";
function DeskFeed({ host, sessionId }: { host: string; sessionId: string }) {
  const img = useRef<HTMLImageElement>(null);
  useDesktopFrames(host, sessionId, img, true);
  return <img ref={img} alt="" className={HIDDEN} />;
}
function WebFeed({ sessionId }: { sessionId: string }) {
  const v = useBrowserView(sessionId, true);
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
