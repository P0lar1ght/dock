// 一个 MCP App 界面：沙箱 iframe + 官方 AppBridge（@modelcontextprotocol/ext-apps，规范 2026-01-26）。
//
// 安全：
// - iframe 只给 `allow-scripts`（不同源：碰不到本窗口的 DOM、存储、Tauri IPC）；
// - 文档最前面注入 CSP（dock-core appCsp）：默认不联网，资源 `_meta.ui.csp` 声明的来源才放开；
// - 界面只经 AppBridge 说话：调工具走 `mcp/app/call`（Dock 只认同一服务器、visibility 含 app 的工具），
//   读资源只认同一服务器的 `ui://`，发消息走输入框同一条路（在跑就排队）。
//
// 调用（工具输入 / 结果）是声明式的：`call` 换了就先发 tool-input，结果到了再发 tool-result。
// 模型还在写参数时（`call.partial`）发 tool-input-partial，参数写完、调用开始后同一个 key 再来
// 一遍完整的（见 live.ts）。面板里一个界面会陆续收到多次调用。

import { useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle } from "lucide-react";
import { AppBridge, PostMessageTransport, type McpUiDisplayMode, type McpUiHostContext } from "@modelcontextprotocol/ext-apps/app-bridge";
import { appAllow, appCsp, cleanSources, viewToolsForExpose, type McpAppResource, type McpAppTool } from "dock-core";
import { openUrl } from "@tauri-apps/plugin-opener";
import { invoke } from "@tauri-apps/api/core";
import { IN_TAURI } from "../../components/chrome";
import { useDockStore, useDockClient } from "../../dock/store";
import { useDarkTheme } from "../../dock/prefs";
import { currentClient, type DockClient } from "../../dock/client";
import { CanvasActivity } from "./CanvasActivity";
import { FRAME_SHIM, lendFrames } from "./frames";
import { appCall, appContext, appRead, appResource, appViewExpose, handleViewCalls, viewToolsSupported } from "./api";

/** 交给界面的一次调用。`result` 到了才发 tool-result；`cancelled` 发 tool-cancelled。 */
export interface FrameCall {
  /** 换了就是新的一次调用（工具调用 id）。 */
  key: string;
  args: Record<string, unknown>;
  /** 模型还在写参数：`args` 是补全过的残缺参数，发 tool-input-partial。 */
  partial?: boolean;
  result?: Record<string, unknown> | null;
  cancelled?: string | null;
}

export interface AppFrameProps {
  server: string;
  uri: string;
  /** 界面里的调用、上下文记在哪个会话上；没有会话时界面只能看。 */
  threadId: string | null;
  /** 创建这个界面的那颗工具（`hostContext.toolInfo`）；面板从菜单打开时没有。 */
  tool: McpAppTool | null;
  call: FrameCall | null;
  displayMode: McpUiDisplayMode;
  /** 界面请求换显示方式：回实际给的。 */
  onRequestMode: (mode: McpUiDisplayMode) => McpUiDisplayMode;
  /** 内联时跟着界面报的高度走；面板里铺满。 */
  fill?: boolean;
  className?: string;
}

/**
 * Dock 自带的画布：只有它收得到 `hostContext.dockActivity`（Agent 此刻在干什么、正在想的那一句）。
 * 别的 MCP App 不给——对话内容不顺手漏给第三方界面。
 */
const CANVAS = { server: "canvas", uri: "ui://canvas/board.html" };

const HOST_INFO = { name: "Dock", version: "0.1.0" };

/** 规范的主题变量（和 GUI 同一套颜色；深色主题见 DARK_COLORS）。界面可以不用。 */
const STYLE_VARIABLES = {
  "--color-background-primary": "#ffffff",
  "--color-background-secondary": "#fafafa",
  "--color-background-tertiary": "#f0f0f2",
  "--color-background-inverse": "#1c1c1e",
  "--color-background-info": "#e8f2ff",
  "--color-background-danger": "#fef2f2",
  "--color-background-success": "#ecfdf3",
  "--color-background-warning": "#fff8e6",
  "--color-text-primary": "#1c1c1e",
  "--color-text-secondary": "#3a3a3c",
  "--color-text-tertiary": "#636366",
  "--color-text-inverse": "#ffffff",
  "--color-text-info": "#0a84ff",
  "--color-text-danger": "#d70015",
  "--color-text-success": "#248a3d",
  "--color-text-warning": "#c93400",
  "--color-border-primary": "#e5e5ea",
  "--color-border-secondary": "#ececf0",
  "--color-ring-primary": "#0a84ff",
  "--font-sans": '-apple-system, BlinkMacSystemFont, "SF Pro Text", "PingFang SC", "Helvetica Neue", sans-serif',
  "--font-mono": 'ui-monospace, "SF Mono", SFMono-Regular, Menlo, monospace',
  "--border-radius-sm": "6px",
  "--border-radius-md": "8px",
  "--border-radius-lg": "12px",
} as Record<string, string>;

/** 深色主题下换掉的那些颜色（和 styles.css 的深色色板一致）。 */
const DARK_COLORS: Record<string, string> = {
  "--color-background-primary": "#28282b",
  "--color-background-secondary": "#202022",
  "--color-background-tertiary": "#2c2c30",
  "--color-background-inverse": "#f2f2f5",
  "--color-background-info": "#1f3350",
  "--color-background-danger": "#3a2224",
  "--color-background-success": "#1d3526",
  "--color-background-warning": "#3a2f1b",
  "--color-text-primary": "#f2f2f5",
  "--color-text-secondary": "#d6d6db",
  "--color-text-tertiary": "#a6a6ad",
  "--color-text-inverse": "#1c1c1e",
  "--color-text-info": "#64a8ff",
  "--color-text-danger": "#ff8a80",
  "--color-text-success": "#6cd38a",
  "--color-text-warning": "#ffad66",
  "--color-border-primary": "#3a3a3e",
  "--color-border-secondary": "#2e2e31",
};

type StyleVariables = McpUiHostContext["styles"] extends { variables?: infer V } ? V : never;

/** 按主题给界面的主题和样式变量（MCP Apps 的 hostContext.theme / styles）。 */
function themeContext(dark: boolean): Pick<McpUiHostContext, "theme" | "styles"> {
  const variables = dark ? { ...STYLE_VARIABLES, ...DARK_COLORS } : STYLE_VARIABLES;
  return { theme: dark ? "dark" : "light", styles: { variables: variables as StyleVariables } };
}

/**
 * 沙箱里（只有 allow-scripts，不同源）碰 localStorage / sessionStorage 会抛 SecurityError。
 * 第三方界面常拿它存视图状态（官方 map 示例就是）：换成只在内存里的一份，重载后没了，但不报错。
 */
const STORAGE_SHIM = `<script>(()=>{const m=()=>{const d=new Map();return{get length(){return d.size},clear:()=>d.clear(),getItem:k=>d.has(String(k))?d.get(String(k)):null,key:i=>[...d.keys()][i]??null,removeItem:k=>{d.delete(String(k))},setItem:(k,v)=>{d.set(String(k),String(v))}}};for(const n of["localStorage","sessionStorage"]){try{void window[n].length}catch{Object.defineProperty(window,n,{value:m(),configurable:true})}}})();</script>`;

/** 把 CSP、存储垫片和借帧垫片（见 frames.ts）塞进界面文档 `<head>` 的最前面（没有 `<head>` 就补一个）。 */
function wrap(html: string, csp: string): string {
  const meta = `<meta http-equiv="Content-Security-Policy" content="${csp.replace(/"/g, "&quot;")}"><meta charset="utf-8">${STORAGE_SHIM}${FRAME_SHIM}`;
  const m = /<head[^>]*>/i.exec(html);
  if (m) return html.slice(0, m.index + m[0].length) + meta + html.slice(m.index + m[0].length);
  const doctype = /^\s*<!doctype[^>]*>/i.exec(html);
  if (doctype) return doctype[0] + `<head>${meta}</head>` + html.slice(doctype[0].length);
  return `<!doctype html><html><head>${meta}</head><body>${html}</body></html>`;
}

function containerOf(el: HTMLIFrameElement | null, mode: McpUiDisplayMode): McpUiHostContext["containerDimensions"] {
  const box = el?.parentElement?.getBoundingClientRect();
  const width = Math.round(box?.width ?? 0);
  if (mode === "inline") return width > 0 ? { width, maxHeight: 720 } : { maxHeight: 720 };
  const height = Math.round(box?.height ?? 0);
  return width > 0 && height > 0 ? { width, height } : { maxHeight: 720 };
}

/**
 * 界面跑在哪：Tauri 里交给 src-tauri 的 mcpapp:// 协议，每台服务器一个真实源（能给
 * allow-same-origin，Worker、存储都正常）；浏览器里（无头测试）退回 srcdoc（不透明源）。
 * localStorage 里 `dock-gui.mcpAppSrcdoc = 1` 强制走 srcdoc（对照测试用）。
 */
async function hostedSrc(server: string, html: string, csp: string): Promise<string | null> {
  if (!IN_TAURI || localStorage.getItem("dock-gui.mcpAppSrcdoc") === "1") return null;
  return invoke<string>("mcp_app_doc", { origin: originKey(server), html, csp });
}

/** 源键：服务器名的安全字符 + 8 位哈希（同名不同写法也分得开），能当主机名的一段。 */
function originKey(server: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < server.length; i++) h = Math.imul(h ^ server.charCodeAt(i), 0x01000193) >>> 0;
  const slug = server.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "app";
  return `${slug}-${h.toString(16).padStart(8, "0")}`;
}

const errText = (e: unknown) => (e instanceof Error ? e.message.replace(/^[\w/]+: /, "") : String(e));

function textOf(content: unknown): string {
  if (!Array.isArray(content)) return "";
  return content
    .map((b) => (b && typeof b === "object" && (b as { type?: unknown }).type === "text" ? String((b as { text?: unknown }).text ?? "") : ""))
    .filter(Boolean)
    .join("\n");
}

export function AppFrame({ server, uri, threadId, tool, call, displayMode, onRequestMode, fill = false, className = "" }: AppFrameProps) {
  const store = useDockStore();
  const client = useDockClient();
  const [resource, setResource] = useState<McpAppResource | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [doc, setDoc] = useState<string | null>(null);
  const [src, setSrc] = useState<string | null>(null);
  const [ready, setReady] = useState(false);
  const [height, setHeight] = useState(320);
  const frame = useRef<HTMLIFrameElement>(null);
  const bridge = useRef<AppBridge | null>(null);
  // 处理函数里读最新值，不为它们重建桥。
  const dark = useDarkTheme();
  const live = useRef({ threadId, onRequestMode, displayMode, dark });
  live.current = { threadId, onRequestMode, displayMode, dark };

  useEffect(() => {
    let alive = true;
    setResource(null);
    setError(null);
    appResource(client, server, uri).then(
      (r) => alive && setResource(r),
      (e) => alive && setError(errText(e)),
    );
    return () => {
      alive = false;
    };
  }, [client, server, uri, attempt]);

  const csp = useMemo(() => (resource ? appCsp(resource.csp) : ""), [resource]);

  // 桥先连上，再给 iframe 文档：界面一加载就会发 `ui/initialize`。
  useEffect(() => {
    const win = frame.current?.contentWindow;
    if (!resource || !win) return;
    const hostContext: McpUiHostContext = {
      ...themeContext(live.current.dark),
      platform: "desktop",
      locale: navigator.language,
      timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      displayMode: live.current.displayMode,
      availableDisplayModes: ["inline", "fullscreen"],
      // 内联：宽度跟对话流、高度最多 720（界面报尺寸，宿主照着撑开）；面板：铺满，量出来的实际尺寸。
      containerDimensions: containerOf(frame.current, live.current.displayMode),
      ...(tool
        ? {
            toolInfo: {
              tool: { name: tool.name, description: tool.description, inputSchema: { type: "object", ...tool.inputSchema } },
            },
          }
        : {}),
    } as McpUiHostContext;
    const b = new AppBridge(
      null,
      HOST_INFO,
      {
        openLinks: {},
        downloadFile: {},
        serverTools: {},
        serverResources: {},
        logging: {},
        updateModelContext: { text: {}, structuredContent: {} },
        message: { text: {} },
        sandbox: {
          csp: resource.csp
            ? {
                connectDomains: cleanSources(resource.csp.connectDomains),
                resourceDomains: cleanSources(resource.csp.resourceDomains),
                frameDomains: cleanSources(resource.csp.frameDomains),
                baseUriDomains: cleanSources(resource.csp.baseUriDomains),
              }
            : {},
        },
      },
      { hostContext },
    );
    const needThread = () => {
      const id = live.current.threadId;
      if (!id) throw new Error("先打开一个会话再用这个界面");
      return id;
    };
    b.oncalltool = async (params) =>
      (await appCall(client, needThread(), server, params.name, (params.arguments ?? {}) as Record<string, unknown>)) as never;
    // 界面读自己那台服务器的资源（server 按实例定死，不用 iframe 传来的）。
    b.onreadresource = async (params) => {
      const raw = await appRead(client, server, params.uri);
      if (raw) return raw as never;
      // 旧版 Dock 没有 mcp/app/read：只能读 ui:// 界面。
      if (!params.uri.startsWith("ui://")) throw new Error("这个版本的 Dock 只能给界面读 ui:// 资源");
      const r = await appResource(client, server, params.uri);
      return { contents: [{ uri: params.uri, mimeType: r.mimeType ?? "text/html;profile=mcp-app", text: r.html }] };
    };
    b.onmessage = async (params) => {
      const text = textOf(params.content).trim();
      const id = live.current.threadId;
      if (!text || !id) return { isError: true };
      return (await store.send(id, text)) ? {} : { isError: true };
    };
    b.onopenlink = async (params) => {
      if (!/^https?:\/\//i.test(params.url)) return { isError: true };
      await openUrl(params.url).catch(() => window.open(params.url, "_blank", "noopener"));
      return {};
    };
    // 界面要存文件（比如画布导出的视频）：桌面端弹「存储为」对话框；浏览器预览里走普通下载。
    b.ondownloadfile = async ({ contents }) => {
      for (const c of contents) {
        if (c.type === "resource_link") {
          if (!/^https?:\/\//i.test(c.uri)) return { isError: true };
          await openUrl(c.uri).catch(() => window.open(c.uri, "_blank", "noopener"));
          continue;
        }
        const r = c.resource as { uri: string; mimeType?: string; blob?: string; text?: string };
        const name = decodeURIComponent(r.uri.split(/[\\/]/).pop() || "download");
        if (IN_TAURI) {
          const path =
            typeof r.blob === "string"
              ? await invoke<string | null>("save_base64_file", { name, data: r.blob })
              : await invoke<string | null>("save_text_file", { name, contents: r.text ?? "" });
          if (!path) return { isError: true };
        } else {
          const body = typeof r.blob === "string" ? Uint8Array.from(atob(r.blob), (ch) => ch.charCodeAt(0)) : (r.text ?? "");
          const url = URL.createObjectURL(new Blob([body], { type: r.mimeType ?? "application/octet-stream" }));
          const a = document.createElement("a");
          a.href = url;
          a.download = name;
          a.click();
          window.setTimeout(() => URL.revokeObjectURL(url), 60_000);
        }
      }
      return {};
    };
    b.onupdatemodelcontext = async (params) => {
      await appContext(
        client,
        needThread(),
        server,
        uri,
        params.content as unknown[] | undefined,
        params.structuredContent as Record<string, unknown> | undefined,
      );
      return {};
    };
    b.onrequestdisplaymode = async (params) => ({ mode: live.current.onRequestMode(params.mode) });
    b.onsizechange = (params) => {
      if (typeof params.height === "number" && params.height > 0) setHeight(Math.min(720, Math.max(48, Math.ceil(params.height))));
    };
    b.onloggingmessage = (params) => console.debug(`[mcp-app ${server}]`, params.level, params.data);
    b.oninitialized = () => setReady(true);
    let alive = true;
    const stopFrames = lendFrames(frame.current!);
    b.connect(new PostMessageTransport(win, win)).then(
      async () => {
        const html = wrap(resource.html, csp);
        const hosted = await hostedSrc(server, html, csp).catch(() => null);
        if (!alive) return;
        if (hosted) setSrc(hosted);
        else setDoc(html);
      },
      (e) => alive && setError(errText(e)),
    );
    bridge.current = b;
    const foreground = currentClient();
    return () => {
      alive = false;
      stopFrames();
      setReady(false);
      setDoc(null);
      setSrc(null);
      bridge.current = null;
      // 经典界面切走了网关（这一页跟着卸下）就别收尾：界面卸下，那条连接上的租约留着。
      // Spatial 里画别的主机（`GatewayScope`）不算切走，照常收尾。
      if (currentClient() !== foreground) return;
      void b.teardownResource({}).catch(() => {});
      void b.close().catch(() => {});
    };
    // `tool` 只用来填初始上下文，换调用不重建界面。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, resource, csp, server, uri]);

  // 界面自己登记了工具（appCapabilities.tools）：报给 Dock，这个会话的模型就能调；工具表变了
  // 再报，重连后（租约换了）再报，卸下时收回。报和收回排成一队，晚到的报不会盖掉收回。
  useEffect(() => {
    const b = bridge.current;
    if (!ready || !b || !threadId || !viewToolsSupported(client) || !b.getAppCapabilities()?.tools) return;
    const viewId = crypto.randomUUID();
    let alive = true;
    let queue: Promise<unknown> = Promise.resolve();
    const report = (list: () => Promise<unknown>) => {
      queue = queue
        .then(async () => {
          const listed = await list();
          await appViewExpose(client, { threadId, viewId, server, resourceUri: uri, tools: viewToolsForExpose(listed) });
        })
        .catch((e) => console.warn(`[mcp-app ${server}] 界面工具报不上去`, e));
    };
    const relist = () => {
      if (alive) report(() => b.listTools({}).catch(() => null));
    };
    relist();
    b.setNotificationHandler("notifications/tools/list_changed", relist);
    const offCalls = handleViewCalls(client, viewId, async (call) =>
      (await b.callTool({ name: call.name, arguments: call.arguments })) as Record<string, unknown>,
    );
    const offState = client.onState((s) => s === "open" && relist());
    const foreground = currentClient();
    return () => {
      alive = false;
      // 同一座桥上换会话（同项目的面板不重建界面）会再登记一次；SDK 不许同一方法登记两回
      // （直接抛错，effect 里抛 = 整个 GUI 卸掉白屏），收尾时先撤掉。
      b.removeNotificationHandler("notifications/tools/list_changed");
      offCalls();
      offState();
      // 经典界面切走了网关就不收回（同上）；别的情况照常收回。
      if (currentClient() === foreground) report(async () => null);
    };
  }, [client, ready, threadId, server, uri]);

  // 显示方式变了（内联 → 面板）告诉界面。
  useEffect(() => {
    if (ready) void bridge.current?.sendHostContextChange({ displayMode, containerDimensions: containerOf(frame.current, displayMode) });
  }, [ready, displayMode]);

  // 换了主题（设置里切、跟随系统时系统切了）告诉界面：画布之类的界面跟着换深浅。
  useEffect(() => {
    if (ready) void bridge.current?.sendHostContextChange(themeContext(dark));
  }, [ready, dark]);

  // 画布板边的小搭档照着 Agent 此刻在干的事演（看着最新的那张画布时）。
  const acting = ready && threadId !== null && server === CANVAS.server && uri === CANVAS.uri && (displayMode === "fullscreen" || (call !== null && !call.result && !call.cancelled));
  const sendActivity = (a: { kind: string; text?: string } | null) => void bridge.current?.sendHostContextChange({ dockActivity: a } as McpUiHostContext);

  // 调用：先发输入，结果到了再发结果。
  const sentInput = useRef<string | null>(null);
  const sentResult = useRef<string | null>(null);
  useEffect(() => {
    const b = bridge.current;
    if (!ready || !b || !call) return;
    // 模型还在写参数：发补全过的残缺参数（规范允许发零到多次，完整的 tool-input 之前）。
    // 完整参数已经发过了（晚到的一次节流）就不再发；没开始就作废的发 tool-cancelled。
    if (call.partial) {
      if (call.cancelled) {
        if (sentResult.current !== call.key) {
          sentResult.current = call.key;
          void b.sendToolCancelled({ reason: call.cancelled });
        }
      } else if (sentInput.current !== call.key) {
        void b.sendToolInputPartial({ arguments: call.args });
      }
      return;
    }
    if (sentInput.current !== call.key) {
      sentInput.current = call.key;
      sentResult.current = null;
      void b.sendToolInput({ arguments: call.args });
    }
    if (call.result && sentResult.current !== call.key) {
      sentResult.current = call.key;
      void b.sendToolResult(call.result as never);
    } else if (call.cancelled && sentResult.current !== call.key) {
      sentResult.current = call.key;
      void b.sendToolCancelled({ reason: call.cancelled });
    }
  }, [ready, call]);
  // 重连桥（换会话 / 重试）后要重新发。
  useEffect(() => {
    if (!ready) {
      sentInput.current = null;
      sentResult.current = null;
    }
  }, [ready]);

  if (error) {
    return (
      <div className={`enter-fade flex flex-col items-start gap-1.5 rounded-lg border border-[#fecaca] bg-[#fef6f6] px-3 py-2.5 ${className}`}>
        <span className="flex items-center gap-1.5 text-[12px] font-medium text-[#c0392b]">
          <AlertTriangle size={13} />
          界面打不开
        </span>
        <span className="text-[11.5px] text-[#b91c1c]">{error}</span>
        <button type="button" onClick={() => setAttempt((n) => n + 1)} className="motion-colors text-[11.5px] font-medium text-accent hover:underline">
          重试
        </button>
      </div>
    );
  }
  const bordered = resource?.prefersBorder !== false;
  return (
    <div
      className={`relative overflow-hidden ${fill ? "flex min-h-0 flex-1" : "rounded-lg"} ${bordered && !fill ? "border border-line-strong bg-white" : ""} ${className}`}
      style={fill ? undefined : { height }}
    >
      {!ready && <div className="absolute inset-0 animate-pulse bg-fill" />}
      {acting && <CanvasActivity threadId={threadId} send={sendActivity} />}
      <iframe
        ref={frame}
        title={`${server} 界面`}
        src={src ?? undefined}
        srcDoc={src ? undefined : (doc ?? undefined)}
        // 独立源（mcpapp://）才给 allow-same-origin：源和 GUI 不同，碰不到 GUI；srcdoc 是不透明源，不能给。
        sandbox={src ? "allow-scripts allow-same-origin" : "allow-scripts"}
        allow={appAllow(resource?.permissions ?? null) || undefined}
        className={`h-full w-full border-0 ${ready ? "enter-fade" : "opacity-0"}`}
      />
    </div>
  );
}

/** 连着的 Dock 支不支持 MCP Apps（旧版没有能力位）。 */
export const mcpAppsSupported = (client: DockClient) => !!client.capabilities.mcpApps;
