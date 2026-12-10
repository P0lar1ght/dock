// 空间里的主机：本机 + 打开着的远程（各一份 DockStore，gateways.ts 维护），
// 再加上配置过、还没连上的远程（只在主机栏里列着，点「连接」再打开）。画布上不画主机框，
// 卡片自己标 `@主机:s1`。

import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { SubagentActivity, SubagentStatus, ThreadState } from "dock-core";
import type { SessionSummary } from "../../model";
import { gatewayStore, useGateways, type AppState, type DockStore, type GatewayAttention } from "../../dock/store";
import { remoteList, remoteWhere } from "../../dock/remote";
import { cardKey, type Hidden, type Members } from "./layout";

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
 * 画布上画哪些会话：空间里放着的（`members`，和经典界面开着哪些页无关），加上在跑的、
 * 在等你的、刚跑完的（自动上来）。手动移出的（`hidden` 记着移出时的 `updatedAt`）不画，
 * 直到它又有了新动静（`updatedAt` 变大）。
 */
export function visibleSessions(host: string, app: AppState, members: Members, hidden: Hidden): SessionSummary[] {
  return app.sessions.filter((s) => {
    const key = cardKey(host, s.id);
    const at = hidden[key];
    if (at !== undefined && s.updatedAt <= at) return false;
    return key in members || app.running.has(s.id) || app.waiting.has(s.id) || app.finished.has(s.id);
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

/** 画布上一个子代理：角色、状态、此刻在干嘛。 */
export interface AgentChip {
  agentId: string;
  role: string;
  description: string;
  status: SubagentStatus;
  /** 在跑时在干嘛（工具名 / 回复中 / 思考中）。 */
  doing: string | null;
  /** 最近一条发给它的话（派发时的 prompt，或之后父级发来的）；对话还没到就是 null。 */
  message: string | null;
  /** 派出来的时刻（unix 毫秒）。 */
  startedAt: number;
}

/** 子代理对话里最近一条用户消息（派发的 prompt / 父级后来发的）。 */
function lastMessage(thread: ThreadState | undefined): string | null {
  if (!thread) return null;
  for (let t = thread.turns.length - 1; t >= 0; t--) {
    const items = thread.turns[t].items;
    for (let i = items.length - 1; i >= 0; i--) {
      const it = items[i];
      if (it.kind === "user" && it.text.trim()) return it.text.trim();
    }
  }
  return null;
}

function doingOf(a: SubagentActivity | null): string | null {
  if (!a) return null;
  if (a.kind === "tool") return a.toolName;
  return a.kind === "replying" ? "回复中" : "思考中";
}

/** 在跑的排前面，其余按出现先后。 */
const ORDER: Record<SubagentStatus, number> = { running: 0, idle: 1, failed: 2, completed: 3, cancelled: 4 };

/**
 * 画布上各会话的子代理（键 `cardKey`）。派过子代理的会话拉一次名单（关着的从落盘读）；
 * 订阅各台 store，只有哪个子代理的状态 / 在干嘛变了才出新 Map（流式增量不让画布重排）。
 */
export function useAgents(groups: { host: Host; sessions: SessionSummary[] }[]): Map<string, AgentChip[]> {
  // 画布上的会话都看：开着的页派出的子代理靠实时事件进 store（摘要里的计数要等名单刷新才有）。
  const want = groups.flatMap((g) => (g.host.store ? g.sessions.map((s) => `${g.host.id}/${s.id}`) : [])).join(",");
  // 摘要说派过的（关着的会话从落盘读）主动拉一次名单。
  const load = groups
    .flatMap((g) => (g.host.store ? g.sessions.filter((s) => s.subagentCount > 0).map((s) => `${g.host.id}/${s.id}`) : []))
    .join(",");
  useEffect(() => {
    for (const item of load ? load.split(",") : []) {
      const [host, id] = item.split("/");
      gatewayStore(host)?.ensureSubagents(id);
    }
  }, [load]);

  const hostKey = [...new Set(groups.map((g) => g.host.id))].join("\n");
  const last = useRef<{ key: string; map: Map<string, AgentChip[]> } | null>(null);
  const subscribe = useCallback(
    (fn: () => void) => {
      const offs = hostKey ? hostKey.split("\n").map((id) => gatewayStore(id)?.subscribe(fn)) : [];
      return () => offs.forEach((off) => off?.());
    },
    [hostKey],
  );
  const snapshot = useCallback(() => {
    const map = new Map<string, AgentChip[]>();
    for (const item of want ? want.split(",") : []) {
      const [host, id] = item.split("/");
      const state = gatewayStore(host)?.getSubagents(id);
      if (!state || state.order.length === 0) continue;
      const chips = state.order
        .map((aid) => state.byId[aid])
        .filter((s): s is NonNullable<typeof s> => !!s?.info)
        .map(({ info: i, thread }) => ({
          agentId: i.agentId,
          role: i.role || i.subagentType || "子代理",
          description: i.description,
          status: i.status,
          doing: i.status === "running" ? doingOf(i.activity) : null,
          message: lastMessage(thread),
          startedAt: i.startedAt,
        }))
        .sort((a, b) => ORDER[a.status] - ORDER[b.status]);
      map.set(cardKey(host, id), chips);
    }
    const key = [...map].map(([k, cs]) => `${k}:${cs.map((c) => `${c.agentId}/${c.status}/${c.doing ?? ""}/${c.role}/${c.message?.length ?? 0}:${c.message?.slice(0, 40) ?? ""}`).join("|")}`).join("\n");
    if (last.current?.key === key) return last.current.map;
    last.current = { key, map };
    return map;
  }, [want]);
  return useSyncExternalStore(subscribe, snapshot);
}
