// 插件卡片的数据（`turn/cards/*`）：每个线程一份，第一次有人看这个线程时拉一次
// `turn/cards/list`，之后跟 `turn/cards/updated` 推送。自己一份小 store，不进会话大 store。

import { useSyncExternalStore } from "react";
import {
  EMPTY_TURN_CARDS,
  applyTurnCards,
  parseTurnCardsPush,
  seedTurnCards,
  type TurnCardsState,
} from "dock-core";
import { useCallback } from "react";
import type { DockClient } from "../../dock/client";
import { useDockClient } from "../../dock/store";

// 每台一份（会话在哪台就连哪台：Spatial Workspace 里同时画几台主机的会话）。
interface Cards {
  byThread: Map<string, TurnCardsState>;
  loading: Set<string>;
}
const perClient = new WeakMap<DockClient, Cards>();
const listeners = new Set<() => void>();

function emit() {
  for (const fn of listeners) fn();
}

function cardsOf(c: DockClient): Cards {
  let cards = perClient.get(c);
  if (!cards) {
    const fresh: Cards = { byThread: new Map(), loading: new Set() };
    cards = fresh;
    perClient.set(c, fresh);
    c.onNotification((n) => {
      const push = parseTurnCardsPush(n.method, n.params);
      if (!push) return;
      const state = fresh.byThread.get(push.threadId) ?? EMPTY_TURN_CARDS;
      fresh.byThread.set(push.threadId, applyTurnCards(state, push.turnId, push.cards));
      emit();
    });
  }
  return cards;
}

function load(c: DockClient, threadId: string) {
  const { byThread, loading } = cardsOf(c);
  if (byThread.has(threadId) || loading.has(threadId)) return;
  // 老 Dock 没有这个能力：当没有卡片。
  if (!c.capabilities.turnCards) return;
  loading.add(threadId);
  c.call<{ turns: unknown[] }>("turn/cards/list", { threadId })
    .then((r) => {
      // 拉的这段时间里来过推送：推送更新，保留它。
      const pushed = byThread.get(threadId);
      const seeded = seedTurnCards(r.turns);
      byThread.set(threadId, pushed ? { byTurn: { ...seeded.byTurn, ...pushed.byTurn } } : seeded);
      emit();
    })
    .catch(() => {})
    .finally(() => loading.delete(threadId));
}

const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => {
    listeners.delete(fn);
  };
};

export function useTurnCards(threadId: string): TurnCardsState {
  const c = useDockClient();
  load(c, threadId);
  const get = useCallback(() => cardsOf(c).byThread.get(threadId) ?? EMPTY_TURN_CARDS, [c, threadId]);
  return useSyncExternalStore(subscribe, get);
}

/** 点卡片上的按钮：回一句给用户的提示（可能没有）。 */
export const cardAction = (c: DockClient, threadId: string, cardId: string, action: string) =>
  c.call<{ toast?: string | null }>("turn/cards/action", { threadId, cardId, action }).then((r) => r.toast ?? null);
