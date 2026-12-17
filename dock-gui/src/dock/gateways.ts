// 同时开着的网关：本机一份，加上打开的每台远程。每台一个 DockClient + DockStore，套接字一直连着。
// 主界面只是一个指针（`store` / `dock` 代理到当前这份）。切走不关进程、不拆别的隧道、不重载页面。
// 独立窗（`?session` / `?panel`）只连自己那一台，不把每条远程都打开。

import { listen } from "@tauri-apps/api/event";
import { createContext, createElement, useCallback, useContext, useRef, useSyncExternalStore, type ReactNode } from "react";
import { bindForegroundClient, DockClient } from "./client";
import { gatewayClose, gatewayFocus, gatewayOpen, remoteList, type Remote } from "./remote";
import {
  bindCurrentStore,
  currentStore,
  DockStore,
  type AppState,
} from "./store";
import type { ComposerSettings } from "../model";
import type { JobsState, SubagentsState, ThreadState, TurnChangesState, WorkflowsState } from "dock-core";

/** 后台需要看一眼：出错优先，其次有人在等，其次有一轮在跑。 */
export type GatewayAttention = "error" | "waiting" | "running" | null;

export interface GatewayView {
  /** `"local"` 或远程连接 id。 */
  id: string;
  name: string;
  remote: Remote | null;
  attention: GatewayAttention;
}

export interface GatewayHost {
  /** 主界面正在看的。`"local"` = 本机。 */
  id: string;
  entries: GatewayView[];
}

interface Entry {
  id: string;
  name: string;
  remote: Remote | null;
  store: DockStore;
  client: DockClient;
  attention: GatewayAttention;
  unwatch: () => void;
}

const entries = new Map<string, Entry>();
let order: string[] = [];
const hostListeners = new Set<() => void>();
let snap: GatewayHost = { id: "local", entries: [] };

const PRESET_KEY = "dock-gui.newChatPreset";
const LAST_SESSION_KEY = "dock-gui.lastSession";

function params() {
  return new URLSearchParams(location.search);
}

/** 主窗口没有 `session` / `panel`。拖出去的窗各自连一台。 */
function isMainWindow() {
  const q = params();
  return !q.has("session") && !q.has("panel");
}

function queryGateway(): string | null {
  return params().get("gateway") || null;
}

function attentionOf(store: DockStore): GatewayAttention {
  const app = store.getApp();
  if (app.fatal || app.exited) return "error";
  if (app.waiting.size) return "waiting";
  if (app.running.size) return "running";
  return null;
}

/** 只有需要亮点的变化才通知界面。后台每个 token 不该让前台整页重画。 */
function signature(store: DockStore): string {
  const app = store.getApp();
  return `${app.connection}|${app.running.size}|${app.waiting.size}|${app.fatal ?? ""}|${app.exited ?? ""}|${app.booted}`;
}

function watch(entry: Entry) {
  let prev = "";
  entry.unwatch = entry.store.subscribe(() => {
    const next = signature(entry.store);
    if (next === prev) return;
    prev = next;
    entry.attention = attentionOf(entry.store);
    publish();
  });
}

function views(): GatewayView[] {
  return order.filter((id) => entries.has(id)).map((id) => {
    const e = entries.get(id)!;
    return { id: e.id, name: e.name, remote: e.remote, attention: e.attention };
  });
}

function foregroundKey(): string {
  return currentStore().client.gatewayId ?? "local";
}

function boundId(): string {
  try {
    return entries.size ? foregroundKey() : "local";
  } catch {
    // 第一台 store 在 `bind` 之前就会连上并通知：这时还没有前台。
    return "local";
  }
}

function publish() {
  snap = { id: boundId(), entries: views() };
  hostListeners.forEach((fn) => fn());
}

export function subscribeHost(fn: () => void) {
  hostListeners.add(fn);
  return () => hostListeners.delete(fn);
}

function getHostSnap() {
  return snap;
}

/** 开着的每台网关（`"local"` 或远程连接 id）和它的 store、连接。 */
export function openStores(): { id: string; store: DockStore; client: DockClient }[] {
  return order.flatMap((id) => {
    const e = entries.get(id);
    return e ? [{ id: e.id, store: e.store, client: e.client }] : [];
  });
}

export function foregroundStore(): DockStore {
  return currentStore();
}

/** 某一台开着的网关的 store（不管是不是前台）；没开着是 `null`。Spatial Workspace 按主机画会话用。 */
export function gatewayStore(id: string): DockStore | null {
  return entries.get(!id || id === "local" ? "local" : id)?.store ?? null;
}

function bind(entry: Entry) {
  bindCurrentStore(entry.store);
  bindForegroundClient(() => entry.client);
}

function make(id: string, name: string, remote: Remote | null, client: DockClient): Entry {
  const store = new DockStore(client, remote);
  store.retain();
  const entry: Entry = { id, name, remote, store, client, attention: null, unwatch: () => {} };
  entries.set(id, entry);
  if (!order.includes(id)) order.push(id);
  watch(entry);
  return entry;
}

function ensure(remote: Remote) {
  const existing = entries.get(remote.id);
  if (existing) {
    existing.remote = remote;
    existing.name = remote.name;
    existing.store.setRemote(remote);
    return;
  }
  make(remote.id, remote.name, remote, new DockClient(remote.id));
}

/** 主界面改看哪一台。`null` / `"local"` = 本机。离开的那台照旧连着，只是不再算「正在看」。 */
export function focusGateway(id: string | null) {
  const next = !id || id === "local" ? "local" : id;
  const entry = entries.get(next);
  if (!entry || foregroundKey() === next) return;
  currentStore().focus([]);
  bind(entry);
  publish();
  void gatewayFocus(next === "local" ? null : next).catch((e) => currentStore().reportError(e));
}

/** 打开一条远程并切过去。本机 Dock 不动。 */
export async function openGateway(id: string) {
  await gatewayOpen(id);
  const list = await remoteList();
  const remote = list.remotes.find((r) => r.id === id);
  if (!remote) throw new Error("没有这个连接");
  ensure(remote);
  focusGateway(id);
  publish();
}

/** 关掉一条远程的套接字和隧道。远端进程继续跑。本机关不掉。 */
export async function closeGateway(id: string) {
  if (!id || id === "local") return;
  const entry = entries.get(id);
  if (!entry) {
    await gatewayClose(id);
    return;
  }
  const was = foregroundKey() === id;
  if (was) entry.store.focus([]);
  entry.unwatch();
  entry.store.release();
  entries.delete(id);
  order = order.filter((x) => x !== id);
  if (was) {
    const local = entries.get("local");
    if (local) bind(local);
  }
  publish();
  await gatewayClose(id);
}

function drop(id: string) {
  const entry = entries.get(id);
  if (!entry) return;
  const was = foregroundKey() === id;
  entry.unwatch();
  entry.store.release();
  entries.delete(id);
  order = order.filter((x) => x !== id);
  if (was) {
    const local = entries.get("local");
    if (local) {
      bind(local);
      void gatewayFocus(null).catch(() => {});
    }
  }
  publish();
}

function onReconnect(id: string) {
  const entry = entries.get(id);
  if (!entry) return;
  entry.client.bounce();
  remoteList()
    .then((r) => {
      const remote = r.remotes.find((x) => x.id === id);
      if (!remote || !entries.has(id)) return;
      entry.remote = remote;
      entry.name = remote.name;
      entry.store.setRemote(remote);
      publish();
    })
    .catch(() => {});
}

function listenHost() {
  listen<string>("dock://gateway-reconnect", (e) => onReconnect(e.payload)).catch(() => {});
  listen<string>("dock://gateway-closed", (e) => drop(e.payload)).catch(() => {});
}

function bootMain() {
  make("local", "本机 Dock", null, new DockClient(null));
  bind(entries.get("local")!);
  publish();
  remoteList()
    .then((r) => {
      for (const id of r.opened) {
        const remote = r.remotes.find((x) => x.id === id);
        if (remote) ensure(remote);
      }
      if (r.foreground && entries.has(r.foreground)) focusGateway(r.foreground);
      else publish();
    })
    .catch(() => {});
  listenHost();
}

/** 拖出的窗只连 URL 上那一台，不把主窗口打开的每条远程都连一遍。 */
function bootChild() {
  const id = queryGateway();
  const key = id ?? "local";
  const entry = make(key, id ? "远程 Dock" : "本机 Dock", null, new DockClient(id));
  bind(entry);
  publish();
  if (!id) return;
  remoteList()
    .then((r) => {
      const remote = r.remotes.find((x) => x.id === id);
      if (!remote || !entries.has(id)) return;
      entry.remote = remote;
      entry.name = remote.name;
      entry.store.setRemote(remote);
      publish();
    })
    .catch(() => {});
  listen<string>("dock://gateway-reconnect", (e) => {
    if (e.payload === id) entry.client.bounce();
  }).catch(() => {});
  listen<string>("dock://gateway-closed", (e) => {
    if (e.payload === id) entry.client.close();
  }).catch(() => {});
}

let booted = false;

/**
 * 模块求值时还不能 `new DockStore`：`store.ts` 再导出本文件，求值顺序会先跑到这里，
 * 类还在暂时死区里。入口在两边的模块都求值完之后再调。
 */
export function bootGateways() {
  if (booted) return;
  booted = true;
  if (isMainWindow()) bootMain();
  else bootChild();
  // 重载 / 关窗：每台上本窗口预开、没用上的新对话页关掉（见 DockStore.closePendingNow）。
  window.addEventListener("pagehide", () => {
    for (const entry of entries.values()) entry.store.closePendingNow();
  });
}

function scoped(base: string, gw: string) {
  return gw && gw !== "local" ? `${base}@${gw}` : base;
}

/** 当前前台的网关 id；还没接上时当本机。给非 React 的调用（开窗）用。 */
export function gatewayArg(): string | null {
  try {
    const id = foregroundKey();
    return id === "local" ? null : id;
  } catch {
    return null;
  }
}

/** 新对话默认预设的 localStorage key。本机沿用原来的，远程加 `@id`。 */
export function presetKey(gw = gatewayArg() ?? "local") {
  return scoped(PRESET_KEY, gw);
}

/** 上次在看的会话。本机沿用原来的，远程加 `@id`。 */
export function lastSessionKey(gw = gatewayArg() ?? "local") {
  return scoped(LAST_SESSION_KEY, gw);
}

export function useGateways(): GatewayHost {
  return useSyncExternalStore(subscribeHost, getHostSnap);
}

// ---- 网关作用域 ----
//
// 组件默认跟着前台那台（`store` / `dock` 代理、下面这些 hook）。同一个界面里要画 / 操作别的主机上的
// 会话（Spatial Workspace 的卡片、1D、输入框、浏览器 / MCP App 面板）时，在外面包一层
// `<GatewayScope host="vps">`：里面的 hook 和 `useDockStore()` / `useDockClient()` 都落在那一台，
// 不用先切前台。会话 / 面板组件里调 Dock 一律经这两个 hook，不直接用模块级的 `store` / `dock`。

const GatewayScopeContext = createContext<string | null>(null);

/** 这一棵子树属于哪台网关（`"local"` 或远程 id）。`host` 为空 = 跟着前台。 */
export function GatewayScope({ host, children }: { host: string | null; children: ReactNode }) {
  return createElement(GatewayScopeContext.Provider, { value: host ? (host === "local" ? "local" : host) : null }, children);
}

/** `"local"` 或远程连接 id：外面包了 `GatewayScope` 就是那一台，否则是前台。 */
export function useGatewayId(): string {
  const scoped = useContext(GatewayScopeContext);
  const fg = useGateways().id;
  return scoped ?? fg;
}

/** 这棵子树的 store（见 `GatewayScope`）。那台没开着就退回前台。 */
export function useForegroundStore(): DockStore {
  const scoped = useContext(GatewayScopeContext);
  const get = useCallback(() => (scoped ? (gatewayStore(scoped) ?? foregroundStore()) : foregroundStore()), [scoped]);
  return useSyncExternalStore(subscribeHost, get);
}

/** 会话 / 面板组件调 Dock 用这个（不用模块级 `store`）：落在 `GatewayScope` 指的那台。 */
export const useDockStore = useForegroundStore;

/** 同上，取连接（不用模块级 `dock`）。 */
export function useDockClient(): DockClient {
  return useForegroundStore().client;
}

export function useApp(): AppState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, s.getApp);
}

export function useThread(id: string | null): ThreadState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getThread(id));
}

/**
 * 只订阅会话里派生出来的一小块（面板要的「最近一次浏览器动作」「改过的文件」）：
 * `select` 的结果按 `equal` 没变就沿用上一次的值、不重渲染——流式增量每个都换新的
 * `ThreadState`，用 `useThread` 的面板会跟着每个增量重画一遍。
 *
 * `select` 要稳定（模块级函数，或 `useCallback`）；`equal` 要认得出两次算出来的是同一个
 * 东西（数组用 `sameItems`，配合按条目缓存的派生）。
 */
export function useThreadSelector<T>(
  id: string | null,
  select: (thread: ThreadState) => T,
  equal: (a: T, b: T) => boolean = Object.is,
): T {
  const s = useForegroundStore();
  const last = useRef<{ store: DockStore; thread: ThreadState; select: (thread: ThreadState) => T; value: T } | null>(null);
  const snapshot = () => {
    const thread = s.getThread(id);
    const prev = last.current?.store === s ? last.current : null;
    if (prev && prev.thread === thread && prev.select === select) return prev.value;
    const next = select(thread);
    const value = prev && equal(prev.value, next) ? prev.value : next;
    last.current = { store: s, thread, select, value };
    return value;
  };
  return useSyncExternalStore(s.subscribe, snapshot);
}

/** 两个数组逐个是同一个引用（派生结果按条目缓存时，没变的条目还是原来那个对象）。 */
export function sameItems<T>(a: readonly T[], b: readonly T[]): boolean {
  if (a === b) return true;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
  return true;
}

export function useSubagents(id: string | null): SubagentsState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getSubagents(id));
}

export function useTurnChanges(id: string | null): TurnChangesState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getTurnChanges(id));
}

export function useWorkflows(id: string | null): WorkflowsState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getWorkflows(id));
}

export function useJobs(id: string | null): JobsState {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getJobs(id));
}

export function useEnv(id: string | null): ComposerSettings {
  const s = useForegroundStore();
  return useSyncExternalStore(s.subscribe, () => s.getEnv(id));
}
