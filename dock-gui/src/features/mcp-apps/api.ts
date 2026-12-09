// MCP Apps 的 dock.1 方法（dock-surfaces/dock-gateway/README.md「MCP Apps」）。外形由 dock-core 解析。
// 全部只认受信 ticket（GUI 有）。旧版 Dock 没有能力位 `mcpApps`：工具表当空的。

import {
  looksLikeMcpTool,
  parseMcpAppCallRecord,
  parseMcpAppResource,
  parseMcpAppTools,
  parseViewCall,
  type McpAppCallRecord,
  type McpAppResource,
  type McpAppTool,
  type McpAppViewCall,
  type McpAppViewTool,
} from "dock-core";
import { RpcError, type DockClient } from "../../dock/client";
import { bumpToolCards } from "../registry";

// 每个函数都带上连哪台（`DockClient`）：Spatial Workspace 里同一个窗口同时画几台主机的会话，
// 不能默认前台那台。组件里经 `useDockClient()` 拿（跟着 `GatewayScope`）。

export const supported = (c: DockClient) => !!c.capabilities.mcpApps;

export async function appTools(c: DockClient): Promise<McpAppTool[]> {
  await c.connect();
  return supported(c) ? c.call("mcp/app/tools").then(parseMcpAppTools) : [];
}

export async function appResource(c: DockClient, server: string, uri: string): Promise<McpAppResource> {
  const r = parseMcpAppResource(await c.call("mcp/app/resource", { server, uri }));
  if (!r) throw new Error("界面资源是空的");
  return r;
}

/** 界面读自己服务器的资源（视频、数据……），原样的 ReadResourceResult。旧版 Dock 没有这个方法时回 null。 */
export async function appRead(c: DockClient, server: string, uri: string): Promise<Record<string, unknown> | null> {
  try {
    return await c.call<Record<string, unknown>>("mcp/app/read", { server, uri });
  } catch (e) {
    if (e instanceof RpcError && e.code === "method_not_found") return null;
    throw e;
  }
}

export const appCall = (c: DockClient, threadId: string, server: string, tool: string, args: Record<string, unknown>) =>
  c.call<Record<string, unknown>>("mcp/app/call", { threadId, server, tool, arguments: args });

export const appResult = (c: DockClient, threadId: string, toolCallId: string): Promise<McpAppCallRecord | null> =>
  c.call("mcp/app/result", { threadId, toolCallId }).then(parseMcpAppCallRecord);

export const appContext = (
  c: DockClient,
  threadId: string,
  server: string,
  resourceUri: string,
  content: unknown[] | undefined,
  structuredContent: Record<string, unknown> | undefined,
) => c.call("mcp/app/context", { threadId, server, resourceUri, content: content ?? null, structuredContent: structuredContent ?? null });

// ---- 界面自己的工具（规范 appCapabilities.tools）：报给 Dock，模型调用时交给界面跑 ----

/** 连着的 Dock 认不认界面工具（旧版没有能力位 `mcpAppViewTools`）。 */
export const viewToolsSupported = (c: DockClient) => !!c.capabilities.mcpAppViewTools;

/** 报（替换）一个界面实例的工具；`tools` 空 = 收回。Dock 按这条连接记，断开时一并收回（重连后要重报）。 */
export const appViewExpose = (
  c: DockClient,
  p: { threadId: string; viewId: string; server: string; resourceUri: string; tools: McpAppViewTool[] },
) => c.call<{ tools: string[] }>("mcp/app/view/expose", p);

type ViewHandler = (call: McpAppViewCall) => Promise<Record<string, unknown>>;
const viewHandlers = new Map<string, ViewHandler>();
/** 已经在听 `mcp/app/view/call` 的连接（界面挂在哪台就听哪台，每台只挂一次）。 */
const listening = new WeakSet<DockClient>();

/** 这个界面实例来接 `c` 那台推来的调用；返回取消函数。 */
export function handleViewCalls(c: DockClient, viewId: string, fn: ViewHandler): () => void {
  viewHandlers.set(viewId, fn);
  if (!listening.has(c)) {
    listening.add(c);
    // 结果送回收到这条推送的那台。
    c.onNotification((n) => {
      if (n.method !== "mcp/app/view/call") return;
      const call = parseViewCall(n.params);
      const handler = call && viewHandlers.get(call.viewId);
      if (!call || !handler) return;
      handler(call).then(
        (result) => c.call("mcp/app/view/result", { callId: call.callId, result }),
        (e: unknown) => c.call("mcp/app/view/result", { callId: call.callId, error: e instanceof Error ? e.message : String(e) }),
      ).catch(() => {});
    });
  }
  return () => {
    if (viewHandlers.get(viewId) === fn) viewHandlers.delete(viewId);
  };
}

// ---- 带界面的工具表：每台一份 ----

interface Table {
  tools: McpAppTool[];
  listeners: Set<() => void>;
  loadedAt: number;
  loading: Promise<void> | null;
}

const tables = new Map<DockClient, Table>();
/** 任何一台的工具表变了（面板解析器按主机问，跟着刷新）。 */
const anyListeners = new Set<() => void>();

function table(c: DockClient): Table {
  let t = tables.get(c);
  if (!t) {
    const fresh: Table = { tools: [], listeners: new Set(), loadedAt: 0, loading: null };
    t = fresh;
    tables.set(c, fresh);
    // 重连之后重拉：Dock 可能重启过，服务器和工具表都换了。
    c.onState((state) => {
      if (state === "open" && fresh.loadedAt !== 0) void load(c);
    });
  }
  return t;
}

function load(c: DockClient) {
  const t = table(c);
  if (t.loading) return t.loading;
  t.loading = appTools(c)
    .then(
      (list) => {
        t.tools = list;
        t.listeners.forEach((fn) => fn());
        anyListeners.forEach((fn) => fn());
        // 对话流里哪些调用算界面产物（不折进「用时」）跟着工具表变。
        bumpToolCards();
      },
      () => {},
    )
    .finally(() => {
      t.loadedAt = Date.now();
      t.loading = null;
    });
  return t.loading;
}

export function subscribeTools(c: DockClient, fn: () => void) {
  const t = table(c);
  if (t.loadedAt === 0) void load(c);
  t.listeners.add(fn);
  return () => {
    t.listeners.delete(fn);
  };
}

/** 任何一台的工具表变了就通知（不触发加载：加载跟着 `getTools` / `subscribeTools`）。 */
export function subscribeAnyTools(fn: () => void) {
  anyListeners.add(fn);
  return () => {
    anyListeners.delete(fn);
  };
}

/** `c` 那台带界面的工具；还没拉过就先回空的、开始拉（拉到了经 `subscribe*` 通知）。 */
export function getTools(c: DockClient): McpAppTool[] {
  const t = table(c);
  if (t.loadedAt === 0 && !t.loading) void load(c);
  return t.tools;
}

/**
 * 遇到不认识的 `mcp_*` 工具：服务器可能刚连上、刚换了工具表，重拉一次（10 秒内不重复）。
 * 网关不推工具表的变化。
 */
export function noticeTool(c: DockClient, toolName: string, args: unknown) {
  if (!looksLikeMcpTool(toolName, args)) return;
  if (Date.now() - table(c).loadedAt < 10_000) return;
  void load(c);
}
