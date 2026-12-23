// 把「Agent 此刻在干什么」告诉画布：板边的小搭档跟着想、跟着写、等你点头时朝你挥手。
// 单独一个组件：只有在看着的那张画布才订会话、才推，AppFrame 不跟着流式增量重渲染。

import { useCallback, useEffect, useRef } from "react";
import type { ThreadState } from "dock-core";
import { doingOf, type Doing } from "../../dock/activity";
import { useWritingItems } from "../../dock/liveTools";
import { useThreadSelector } from "../../dock/store";

/** 正在想的那句话边写边变：最快这么久推一次。 */
const EVERY_MS = 220;
const same = (a: Doing, b: Doing) => a.kind === b.kind && a.text === b.text;

export function CanvasActivity({ threadId, send }: { threadId: string; send: (a: { kind: string; text?: string } | null) => void }) {
  const writing = useWritingItems(threadId);
  const select = useCallback((t: ThreadState) => doingOf(t, writing), [writing]);
  const { kind: live, text } = useThreadSelector(threadId, select, same);
  const sender = useRef(send);
  sender.current = send;
  // 打开时早就干完的不演；看着它干完的才庆祝。
  const was = useRef(false);
  const last = useRef(0);
  useEffect(() => {
    const over = live === "idle" || live === "done" || live === "error";
    if (over && !was.current) return;
    was.current = !over;
    const wait = Math.max(0, last.current + EVERY_MS - performance.now());
    const t = window.setTimeout(() => {
      last.current = performance.now();
      sender.current(live === "idle" ? null : { kind: live, ...(text ? { text } : {}) });
    }, wait);
    return () => window.clearTimeout(t);
  }, [live, text]);
  useEffect(() => () => sender.current(null), []);
  return null;
}
