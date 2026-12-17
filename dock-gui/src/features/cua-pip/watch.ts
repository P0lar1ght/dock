// CUA 悬浮画中画的开窗逻辑（主窗口后台跑，registry 的 registerAppWatcher）。
// 画中画本身见 CuaPip.tsx，窗口见 src-tauri/src/cua_pip.rs。
//
// 看每台开着的网关上正在跑的会话：最新一轮里有一次 cua-driver 调用正在跑，就把画中画开给这个会话。
// - 同一时间只有一扇。别的会话也在用桌面时，正在看的那个会话最近 STICKY_MS 内还在动桌面就不抢。
// - 用户在画中画上点了关闭：这个会话的这一轮不再弹，下一轮照常。
// - 关窗由画中画自己做（这一轮结束后淡出），这里只管开。
// - 画中画放大了（用户在用）：别的会话再动桌面也不换走它；那扇窗关了才恢复。

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Turn } from "dock-core";
import { openStores, subscribeHost } from "../../dock/gateways";
import { prefs } from "../../dock/prefs";
import { calledTool } from "../../components/toolCall";

export const CUA_PREFIX = "mcp_cua-driver__";
/** 画中画 → 主窗口：用户关掉了（载荷 PipTarget + turnId）。 */
export const PIP_DISMISSED = "dock://cua-pip-dismissed";
/** 画中画 → 主窗口：放大 / 收起了（载荷 PipTarget + expanded）。 */
export const PIP_EXPANDED = "dock://cua-pip-expanded";
/** 画中画窗口的 label（和 cua_pip.rs 的 LABEL 一致）。 */
const PIP_LABEL = "panel-cua-pip";

export interface PipTarget {
  sessionId: string;
  /** 远程连接 id；本机是 `null`。 */
  gateway: string | null;
}

/** 正在看的会话最近这么久内动过桌面，别的会话就不把画中画抢走。 */
const STICKY_MS = 8000;
/** 往回找最近一次工具调用最多看几条（一轮里工具调用常常夹着文字、思考）。 */
const LOOKBACK = 8;

/** 这一轮里最近那次工具调用，是 cua-driver 的且正在跑：回它的 id。 */
export function runningCuaCall(turn: Turn | undefined): string | null {
  if (!turn) return null;
  const items = turn.items;
  for (let i = items.length - 1, n = 0; i >= 0 && n < LOOKBACK; i--, n++) {
    const item = items[i];
    if (item.kind !== "tool") continue;
    return item.status === "running" && calledTool(item).name.startsWith(CUA_PREFIX) ? item.id : null;
  }
  return null;
}

/** 主窗口挂上时调。浏览器预览（没有 Tauri）什么都不做。 */
export function watchCuaPip(): () => void {
  if (!("__TAURI_INTERNALS__" in window)) return () => {};
  const key = (gw: string, sid: string) => `${gw}|${sid}`;
  /** 画中画现在看的会话，和它最近一次动桌面的时间。 */
  let current: { key: string; at: number } | null = null;
  /** 已经为哪次调用开过（同一次调用不反复 invoke）。 */
  let lastCall = "";
  /** 用户关掉过的：会话 → 那一轮。每个会话只记最近一次，不会越攒越多。 */
  const dismissed = new Map<string, string>();
  /** 画中画放大着：用户在用，不换会话。 */
  let expanded = false;

  const check = () => {
    if (!prefs.get().cuaPip) return;
    const now = Date.now();
    for (const { id: gw, store, client } of openStores()) {
      // 没有实时画面的老 Dock（常见于没升级的远程）：画中画只会一直报错，桌面面板里看截图。
      if (!client.capabilities.desktopView) continue;
      for (const sid of store.getApp().running) {
        const turns = store.getThread(sid).turns;
        const turn = turns[turns.length - 1];
        const call = runningCuaCall(turn);
        if (!call || !turn) continue;
        const k = key(gw, sid);
        if (current?.key === k) current.at = now;
        if (dismissed.get(k) === turn.id) continue;
        const callKey = `${k}|${call}`;
        if (callKey === lastCall) continue;
        if (current && current.key !== k && (expanded || now - current.at < STICKY_MS)) continue;
        lastCall = callKey;
        current = { key: k, at: now };
        const target: PipTarget = { sessionId: sid, gateway: gw === "local" ? null : gw };
        invoke("cua_pip_show", { ...target }).catch(() => {});
      }
    }
  };

  // 每台网关的 store 都订上；网关开关时重订。
  let unsubs: (() => void)[] = [];
  const resubscribe = () => {
    unsubs.forEach((u) => u());
    unsubs = openStores().map(({ store }) => store.subscribe(check));
  };
  resubscribe();
  const offHost = subscribeHost(resubscribe);
  const offDismissed = listen<PipTarget & { turnId: string | null }>(PIP_DISMISSED, ({ payload }) => {
    const k = key(payload.gateway ?? "local", payload.sessionId);
    if (payload.turnId) dismissed.set(k, payload.turnId);
    if (current?.key === k) current = null;
  });
  const offExpanded = listen<PipTarget & { expanded: boolean }>(PIP_EXPANDED, ({ payload }) => {
    expanded = payload.expanded;
  });
  const offClosed = listen<string>("window/destroyed", ({ payload }) => {
    if (payload !== PIP_LABEL) return;
    expanded = false;
    current = null;
    lastCall = "";
  });
  return () => {
    unsubs.forEach((u) => u());
    offHost();
    void offDismissed.then((off) => off());
    void offExpanded.then((off) => off());
    void offClosed.then((off) => off());
  };
}
