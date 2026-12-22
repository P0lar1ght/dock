// 正在发生的工具调用：dock.1 只推不记的两路——模型还在写的参数（`item/tool_input_delta`）、
// 前台命令跑着时的输出（`item/tool_output_delta`）。会话状态（store）里没有它们，要实时画的地方自己订。
//
// - 按连接（DockClient）+ 会话各存一份；第一次有人订才挂上去听；
// - 节流：同一个会话 FLUSH_MS 最多通知一次（补全参数要从头扫一遍）；
// - 参数到 `item/tool_started` 为止（之后会话里就有这次调用了，id 相同）；输出到 `item/tool_completed` 为止；
//   一轮结束全清：推过参数的调用不一定会开始。

import { useCallback, useSyncExternalStore } from "react";
import { feedToolInput, feedToolOutput, parseEvent, partialJson, type ToolInputStream, type ToolOutputStream, type TurnItem } from "dock-core";
import type { DockClient, Notification } from "./client";
import { useDockClient } from "./store";

type ToolItem = Extract<TurnItem, { kind: "tool" }>;
/** 模型还在写的一次调用，补全成对话流里一条工具项的样子（id 就是之后真正那条的 id）。 */
export type WritingItem = ToolItem & { writing: true };

const FLUSH_MS = 60;
const NO_ITEMS: WritingItem[] = [];

interface ThreadLive {
  inputs: Map<string, { stream: ToolInputStream; since: number }>;
  outputs: Map<string, ToolOutputStream>;
  /** 上次通知时的样子（订的人拿到的引用在两次通知之间不变）。 */
  writing: WritingItem[];
  shown: Map<string, ToolOutputStream>;
  timer: number;
  listeners: Set<() => void>;
}

const clients = new WeakMap<DockClient, Map<string, ThreadLive>>();

function threadOf(threads: Map<string, ThreadLive>, id: string): ThreadLive {
  let t = threads.get(id);
  if (!t) threads.set(id, (t = { inputs: new Map(), outputs: new Map(), writing: NO_ITEMS, shown: new Map(), timer: 0, listeners: new Set() }));
  return t;
}

function attach(client: DockClient): Map<string, ThreadLive> {
  let threads = clients.get(client);
  if (threads) return threads;
  clients.set(client, (threads = new Map()));
  const all = threads;
  client.onNotification((n) => receive(all, n));
  return threads;
}

function args(raw: string): Record<string, unknown> {
  const v = partialJson(raw);
  return v !== null && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : {};
}

function flush(t: ThreadLive) {
  window.clearTimeout(t.timer);
  t.timer = 0;
  t.writing = [...t.inputs.values()]
    .filter((i) => !i.stream.broken)
    .map(({ stream, since }) => ({
      kind: "tool",
      id: stream.toolCallId,
      name: stream.toolName,
      arguments: args(stream.raw),
      output: "",
      status: "running",
      startedAt: since,
      endedAt: null,
      images: [],
      writing: true,
    }));
  if (!t.writing.length) t.writing = NO_ITEMS;
  t.shown = new Map(t.outputs);
  for (const fn of t.listeners) fn();
}

const METHODS = new Set(["item/tool_input_delta", "item/tool_output_delta", "item/tool_started", "item/tool_completed", "turn/completed", "thread/closed"]);

function receive(threads: Map<string, ThreadLive>, n: Notification) {
  if (!METHODS.has(n.method)) return;
  const id = typeof n.params.threadId === "string" ? n.params.threadId : "";
  if (!id) return;
  if (n.method === "thread/closed") {
    const t = threads.get(id);
    if (t) clear(t);
    if (t && !t.listeners.size) threads.delete(id);
    return;
  }
  const event = parseEvent(n.method, n.params);
  if (!event) return;
  switch (event.method) {
    case "item/tool_input_delta": {
      const t = threadOf(threads, id);
      const prev = t.inputs.get(event.toolCallId);
      t.inputs.set(event.toolCallId, { stream: feedToolInput(prev?.stream, event), since: prev?.since ?? Date.now() });
      t.timer ||= window.setTimeout(() => flush(t), FLUSH_MS);
      return;
    }
    case "item/tool_output_delta": {
      const t = threadOf(threads, id);
      t.outputs.set(event.toolCallId, feedToolOutput(t.outputs.get(event.toolCallId), event));
      t.timer ||= window.setTimeout(() => flush(t), FLUSH_MS);
      return;
    }
    // 这两件事之后以会话里的那一条为准：立刻放手，不等节流（不然同一次调用会画成两条）。
    case "item/tool_started": {
      const t = threads.get(id);
      if (t?.inputs.delete(event.toolCallId)) flush(t);
      return;
    }
    case "item/tool_completed": {
      const t = threads.get(id);
      if (t?.outputs.delete(event.toolCallId)) flush(t);
      return;
    }
    case "turn/completed": {
      const t = threads.get(id);
      // 被插话截开的那一段不是真的结束：还没跑完的命令接着推。
      if (t && !event.steered) clear(t);
      return;
    }
  }
}

function clear(t: ThreadLive) {
  if (!t.inputs.size && !t.outputs.size) return;
  t.inputs.clear();
  t.outputs.clear();
  flush(t);
}

function useLive<T>(threadId: string | null, read: (t: ThreadLive) => T, none: T): T {
  const client = useDockClient();
  const subscribe = useCallback(
    (fn: () => void) => {
      if (!threadId) return () => {};
      const threads = attach(client);
      const t = threadOf(threads, threadId);
      t.listeners.add(fn);
      return () => {
        t.listeners.delete(fn);
        // 没人看、也没有正在发生的：不留空条目。
        if (!t.listeners.size && !t.inputs.size && !t.outputs.size && threads.get(threadId) === t) threads.delete(threadId);
      };
    },
    [client, threadId],
  );
  const get = () => {
    const t = threadId ? clients.get(client)?.get(threadId) : undefined;
    return t ? read(t) : none;
  };
  return useSyncExternalStore(subscribe, get);
}

/** 模型还在写、还没开始的调用。`threadId` 给 `null` 就不订。 */
export const useWritingItems = (threadId: string | null): WritingItem[] => useLive(threadId, (t) => t.writing, NO_ITEMS);

/** 这次调用跑到现在的输出；没有（没开始、跑完了、网关不推）是 `null`。`threadId` 给 `null` 就不订。 */
export const useToolOutput = (threadId: string | null, toolCallId: string): ToolOutputStream | null =>
  useLive(threadId, (t) => t.shown.get(toolCallId) ?? null, null);
