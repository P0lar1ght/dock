// 1D 舞台内部共用的上下文，和「哪条权限请求已经画在右边的卡上了」。

import { createContext, useContext } from "react";
import type { PendingItem } from "dock-core";
import type { Person } from "../figure";
import type { Director } from "./director";
import type { StageLayout } from "./place";
import type { Showing } from "./stage";

export interface StageValue {
  director: Director;
  layout: StageLayout;
  threadId: string;
  /** 左边站着的小人是谁。 */
  person: Person;
  /** 右边的卡挂在这里（portal）；还没挂上是 `null`。 */
  cards: HTMLElement | null;
  setCards: (el: HTMLElement | null) => void;
  claims: Claims;
  /** 正在用动画看哪一轮（theater/）；没在看是 `null`。 */
  showing: Showing;
  onShow: (next: Showing) => void;
}

export const StageContext = createContext<StageValue | null>(null);
export function useStage(): StageValue {
  const stage = useContext(StageContext);
  if (!stage) throw new Error("useStage 只能用在 OneDStage 里面");
  return stage;
}

/**
 * 等批准的那条画在它那次调用的卡上，底下输入框上面就不用再放一张。
 * 只有那张卡真的看得见时才算（`shown`）：滚走了，底下的照常出来。
 */
export class Claims {
  /** 现在等着的那条对到哪次调用。 */
  current: { pending: PendingItem; itemId: string } | null = null;
  /** 已经画出来、看得见的那条请求的 id。 */
  shown: string | null = null;
  private listeners = new Set<() => void>();

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  getShown = () => this.shown;

  set(next: Claims["current"]) {
    if (this.current?.pending === next?.pending && this.current?.itemId === next?.itemId) return;
    this.current = next;
    if (!next || this.shown !== next.pending.id) this.shown = null;
    this.emit();
  }
  show(id: string, on: boolean) {
    const next = on ? id : this.shown === id ? null : this.shown;
    if (next === this.shown) return;
    this.shown = next;
    this.emit();
  }
  private emit() {
    for (const fn of this.listeners) fn();
  }
}
