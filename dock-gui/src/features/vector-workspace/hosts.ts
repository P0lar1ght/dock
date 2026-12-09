// 画布上的主机：本机 + 打开着的远程（各一份 DockStore，gateways.ts 维护），
// 再加上配置过、还没连上的远程（只画一个空框，点「连接」再打开）。

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { SessionSummary } from "../../model";
import { gatewayStore, useGateways, type AppState, type DockStore, type GatewayAttention } from "../../dock/store";
import { remoteList, remoteWhere } from "../../dock/remote";
import { cardKey } from "./layout";

export interface Host {
  /** `"local"` 或远程连接 id。 */
  id: string;
  name: string;
  /** 远程的地址（`ssh user@host` / URL）；本机为 `null`。 */
  where: string | null;
  connected: boolean;
  attention: GatewayAttention;
  store: DockStore | null;
  app: AppState | null;
}

export type CardStatus = "waiting" | "running" | "failed" | "done" | "idle";

/** 一个会话在卡片上的状态：等你 > 在跑 > 刚失败 > 刚完成 > 闲着。 */
export function statusOf(app: AppState, id: string): CardStatus {
  if (app.waiting.has(id)) return "waiting";
  if (app.running.has(id)) return "running";
  const f = app.finished.get(id);
  if (f) return f.status === "failed" ? "failed" : "done";
  return "idle";
}

/**
 * 画布上画哪些会话：开着页的、在跑的、在等你的、刚跑完的。手动移出的（`hidden` 记着移出时的
 * `updatedAt`）不画，直到它又有了新动静（`updatedAt` 变大）。
 */
export function visibleSessions(host: string, app: AppState, hidden: Record<string, number>): SessionSummary[] {
  return app.sessions.filter((s) => {
    const live = s.open || app.running.has(s.id) || app.waiting.has(s.id) || app.finished.has(s.id);
    if (!live) return false;
    const at = hidden[cardKey(host, s.id)];
    return at === undefined || s.updatedAt > at;
  });
}

/** 订阅一组 store 的 AppState：任何一台变了才出新数组（各台的 app 对象本身不变就复用）。 */
function useApps(ids: string[]): (AppState | null)[] {
  const key = ids.join("\n");
  const last = useRef<{ key: string; apps: (AppState | null)[] } | null>(null);
  const subscribe = useCallback(
    (fn: () => void) => {
      const offs = key ? key.split("\n").map((id) => gatewayStore(id)?.subscribe(fn)) : [];
      return () => offs.forEach((off) => off?.());
    },
    [key],
  );
  const snapshot = useCallback(() => {
    const apps = key ? key.split("\n").map((id) => gatewayStore(id)?.getApp() ?? null) : [];
    const prev = last.current;
    if (prev && prev.key === key && prev.apps.every((a, i) => a === apps[i])) return prev.apps;
    last.current = { key, apps };
    return apps;
  }, [key]);
  return useSyncExternalStore(subscribe, snapshot);
}

export function useHosts(): Host[] {
  const { entries } = useGateways();
  const ids = entries.map((e) => e.id);
  const apps = useApps(ids);
  // 配置过但没打开的远程：开着的变了（连上 / 断开）就重列一次。浏览器预览里没有 Tauri，当没有。
  const [offline, setOffline] = useState<{ id: string; name: string; where: string }[]>([]);
  const openKey = ids.join("\n");
  useEffect(() => {
    let live = true;
    remoteList()
      .then((list) => {
        if (!live) return;
        const open = new Set(openKey.split("\n"));
        setOffline(list.remotes.filter((r) => !open.has(r.id)).map((r) => ({ id: r.id, name: r.name, where: remoteWhere(r) })));
      })
      .catch(() => live && setOffline([]));
    return () => {
      live = false;
    };
  }, [openKey]);

  // 只在主机列表 / 哪台的 AppState / 没连上的名单变了才出新数组：画布按它重排节点。
  return useMemo(
    () => [
      ...entries.map((e, i) => ({
        id: e.id,
        name: e.id === "local" ? "此计算机" : e.name,
        where: e.remote ? remoteWhere(e.remote) : null,
        connected: true,
        attention: e.attention,
        store: gatewayStore(e.id),
        app: apps[i] ?? null,
      })),
      ...offline.map((r) => ({ ...r, connected: false, attention: null, store: null, app: null })),
    ],
    [entries, apps, offline],
  );
}
