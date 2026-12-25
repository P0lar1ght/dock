// 同一条连接上，一个会话的浏览器画面、桌面画面各只能有一路：网关只留最后开的那个，先开的收到 `closed: replaced`。
// 同一个窗口里可能有几处都想要（经典面板、Spatial 的右侧面板、画布卡片、工位），以前各开各的，
// 互相顶掉、隔一会儿重开再顶回去，画面来回闪。这里排队：
// - 后挂上的用，先挂上的让出来（不开视图），用的那个走了再接回去；
// - `background`（工位上那块小画面）排在最前面：有别人在就一直让着，没人用才轮到它。
// 开着的那一路谁都能借来画（`useOffer` / `sharedScreen`）：工位让出去以后，画的就是别人那张。
// 按连接分：别的主机、拖出去的独立窗口各是一条连接，互不相干。
// 排队是纯的，测试在 dock-gui/test/view-lease.test.ts。

import { useEffect, useState, useSyncExternalStore, type RefObject } from "react";

export type Lease = (held: boolean) => void;
const leases = new WeakMap<object, Map<string, Lease[]>>();

/** 排上队；回「不要了」。 */
export function joinLease(client: object, key: string, me: Lease, background = false): () => void {
  let byKey = leases.get(client);
  if (!byKey) leases.set(client, (byKey = new Map()));
  let line = byKey.get(key);
  if (!line) byKey.set(key, (line = []));
  if (background) {
    line.unshift(me);
    me(line.length === 1);
  } else {
    line[line.length - 1]?.(false);
    line.push(me);
    me(true);
  }
  const [map, queue] = [byKey, line];
  return () => {
    const at = queue.indexOf(me);
    if (at < 0) return;
    queue.splice(at, 1);
    // 我在队尾（正用着）：交给排在后面的最后一个。
    if (at === queue.length) queue[queue.length - 1]?.(true);
    if (!queue.length && map.get(key) === queue) map.delete(key);
  };
}

/** `null`：还没排上（刚挂上，先别动画面）；`true`：画面归我；`false`：让给了别处。 */
export function useViewLease(client: object | null, key: string | null, background = false): boolean | null {
  const [held, setHeld] = useState<boolean | null>(null);
  useEffect(() => {
    if (!client || !key) {
      setHeld(null);
      return;
    }
    return joinLease(client, key, setHeld, background);
  }, [client, key, background]);
  return held;
}
/** 桌面画面排队用的键（浏览器那边就是会话 id）。 */
export const deskKey = (sessionId: string) => `${sessionId}\ndesktop`;

// ---- 正在收帧的 `<img>`，借给别处画 ----

interface Offer {
  img: HTMLImageElement;
  background: boolean;
}
const offers = new WeakMap<object, Map<string, Offer[]>>();
const listeners = new Set<() => void>();
const changed = () => listeners.forEach((fn) => fn());
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};
const offered = (client: object | null, key: string | null): Offer[] => (client && key && offers.get(client)?.get(key)) || [];

/** 把正在收帧的那张交出来；`live` 变假（断了、让给别处）就收回。 */
export function useOffer(client: object | null, key: string | null, img: RefObject<HTMLImageElement | null>, live: boolean, background = false): void {
  useEffect(() => {
    const el = img.current;
    if (!live || !el || !client || !key) return;
    let byKey = offers.get(client);
    if (!byKey) offers.set(client, (byKey = new Map()));
    const [map, mine] = [byKey, { img: el, background }];
    map.set(key, [...(map.get(key) ?? []), mine]);
    changed();
    return () => {
      const left = (map.get(key) ?? []).filter((o) => o !== mine);
      if (left.length) map.set(key, left);
      else map.delete(key);
      changed();
    };
  }, [client, key, img, live, background]);
}
/** 现在能借到的实时画面；没有回 null。收过帧的才算（换下一帧的空当里，旧的那帧照样画得出来）。 */
export const sharedScreen = (client: object | null, key: string): HTMLImageElement | null =>
  [...offered(client, key)].reverse().find((o) => o.img.naturalWidth > 0)?.img ?? null;
/** 别处（不算工位自己）正开着这一路。 */
export const useTaken = (client: object | null, key: string): boolean => useSyncExternalStore(subscribe, () => offered(client, key).some((o) => !o.background));
