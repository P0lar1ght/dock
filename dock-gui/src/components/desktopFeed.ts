// 桌面实时画面的订阅：网关 `desktop/view/*` 推来的帧、光标、状态。
// 桌面面板（DesktopPanel 的 LiveView）和 CUA 悬浮画中画（CuaPip）共用。
//
// 帧直接写进调用方的 <img>（不进 React 状态，约 4 帧/秒不重渲染）；只有窗口 / 尺寸变了才换 `frame`。
// 断了隔一会儿重开。视图是连接级的：组件卸载就 `desktop/view/close`。

import { useCallback, useEffect, useRef, useState, type RefObject } from "react";
import { currentClient, RpcError } from "../dock/client";
import { deskKey, useOffer, useViewLease } from "../dock/viewLease";
import type { CursorEvent } from "./AgentCursor";

/** 实时画面一帧的元数据（像素走 <img>，不进状态）。 */
export interface LiveFrame {
  width: number;
  height: number;
  source: "agent" | "front" | "pin";
  pid: number | null;
  windowId: number | null;
  label: string;
}

/** 画面状态：网关的 `desktop/view/status`，加上连接中 / 断开。 */
export type ViewState =
  | { kind: "connecting" }
  | { kind: "live" }
  | { kind: "no_window"; message: string }
  | { kind: "capture_failed"; message: string }
  | { kind: "error"; message: string };

export interface DesktopFeed {
  frame: LiveFrame | null;
  hasFrame: boolean;
  state: ViewState;
  cursor: CursorEvent | null;
  /** 叠一个光标事件（agent 正在做的像素点击先滑过去）。 */
  pushCursor: (event: Omit<CursorEvent, "seq">) => void;
  /** 关掉重开（显示区变大了要更清楚的图）。 */
  reopen: () => void;
  /** 上次 open 要的最长边像素。 */
  asked: RefObject<number>;
}

export function useDesktopFeed(
  sessionId: string,
  img: RefObject<HTMLImageElement | null>,
  box: RefObject<HTMLElement | null>,
  opts: {
    /** 钉住的窗口：重开时带上。 */
    pin?: RefObject<{ pid: number; windowId: number } | null>;
    /** 当前视图 id（送操作用）。 */
    viewRef?: RefObject<string | null>;
  } = {},
): DesktopFeed {
  const [frame, setFrame] = useState<LiveFrame | null>(null);
  const [hasFrame, setHasFrame] = useState(false);
  const [state, setState] = useState<ViewState>({ kind: "connecting" });
  const [attempt, setAttempt] = useState(0);
  const [cursor, setCursor] = useState<CursorEvent | null>(null);
  const seq = useRef(0);
  const asked = useRef(0);
  const { pin, viewRef } = opts;
  // 排个队：画布工位上那块桌面画面看到有人在用，就让出来，改借这一张画。
  useViewLease(currentClient(), deskKey(sessionId));
  useOffer(currentClient(), deskKey(sessionId), img, hasFrame);

  useEffect(() => {
    const client = currentClient();
    let alive = true;
    let viewId: string | null = null;
    let last = "";
    setState({ kind: "connecting" });
    setHasFrame(false);
    setCursor(null);
    const off = client.onNotification((n) => {
      if (!n.method.startsWith("desktop/view/")) return;
      const p = n.params as Record<string, unknown>;
      // 首帧可能早于 open 的回包：先按会话收。
      if (p.threadId !== sessionId || (viewId && p.viewId !== viewId)) return;
      if (n.method === "desktop/view/frame") {
        if (img.current) img.current.src = `data:${p.mime ?? "image/png"};base64,${p.data}`;
        const w = (p.window ?? {}) as Record<string, unknown>;
        const next: LiveFrame = {
          width: Number(p.width) || 0,
          height: Number(p.height) || 0,
          source: p.source === "agent" ? "agent" : p.source === "pin" ? "pin" : "front",
          pid: num(w.pid),
          windowId: num(w.windowId),
          // 应用名和窗口标题一样（「计算器 · 计算器」）只留一个。
          label: [...new Set([w.app, w.title].filter((x): x is string => typeof x === "string" && !!x))].join(" · "),
        };
        // 每帧都 setState 会 4 次 / 秒重渲染：只在窗口 / 尺寸变了时换。
        const key = JSON.stringify(next);
        if (key !== last) {
          last = key;
          setFrame(next);
        }
        setHasFrame(true);
        setState((s) => (s.kind === "live" ? s : { kind: "live" }));
      } else if (n.method === "desktop/view/status") {
        const message = typeof p.message === "string" ? p.message : "";
        if (p.state === "no_window") setState({ kind: "no_window", message });
        else if (p.state === "capture_failed") setState({ kind: "capture_failed", message });
      } else if (n.method === "desktop/view/cursor") {
        setCursor({
          seq: ++seq.current,
          x: num(p.x),
          y: num(p.y),
          action: typeof p.action === "string" ? p.action : "click",
          label: typeof p.label === "string" ? p.label : null,
          keys: Array.isArray(p.keys) ? p.keys.map(String) : [],
        });
      } else if (n.method === "desktop/view/closed" && p.reason !== "replaced") {
        viewId = null;
        setCursor(null);
        setState({ kind: "error", message: "cua-driver 断开了，正在重连…" });
        window.setTimeout(() => alive && setAttempt((a) => a + 1), 2000);
      }
    });
    // 按显示区铺满后的实际像素要图（Retina 上最多 2 倍），避免小窗口被放大后发糊。
    // 远程 Dock 的帧走隧道：按 1 倍要、封顶 1280，省带宽。
    const maxDimension = pixelBudget(box.current, !!client.gatewayId);
    asked.current = maxDimension;
    const openArgs: Record<string, unknown> = { threadId: sessionId, maxDimension };
    if (pin?.current) {
      openArgs.pid = pin.current.pid;
      openArgs.windowId = pin.current.windowId;
    }
    client.call<{ viewId: string }>("desktop/view/open", openArgs).then(
      (r) => {
        if (!alive) {
          if (currentClient() === client) client.call("desktop/view/close", { viewId: r.viewId }).catch(() => {});
          return;
        }
        viewId = r.viewId;
        if (viewRef) viewRef.current = r.viewId;
      },
      (e) => {
        if (!alive) return;
        // 网关说这次 open 已被同一会话更新的那次取代：等那次的结果。
        if (e instanceof RpcError && e.code === "superseded") return;
        setState({ kind: "error", message: e instanceof Error ? e.message : String(e) });
        window.setTimeout(() => alive && setAttempt((a) => a + 1), 3000);
      },
    );
    return () => {
      alive = false;
      off();
      if (viewRef) viewRef.current = null;
      if (viewId && currentClient() === client) client.call("desktop/view/close", { viewId }).catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionId, attempt]);

  const pushCursor = useCallback((event: Omit<CursorEvent, "seq">) => setCursor({ ...event, seq: ++seq.current }), []);
  const reopen = useCallback(() => setAttempt((n) => n + 1), []);
  return { frame, hasFrame, state, cursor, pushCursor, reopen, asked };
}

export function num(v: unknown): number | null {
  const n = typeof v === "number" ? v : typeof v === "string" && v.trim() ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
}

/**
 * 显示区铺满后，按较长边的设备像素向驱动要图。上限 2048，下限 640。
 * 远程（帧走隧道）：按 CSS 像素要、上限 1280——4 帧/秒的 Retina 图在慢隧道上会排队变卡。
 */
export function pixelBudget(el: HTMLElement | null, remote = false): number {
  const w = el?.clientWidth ?? 800;
  const h = el?.clientHeight ?? 600;
  const px = Math.max(w, h) * (remote ? 1 : Math.min(2, window.devicePixelRatio || 1));
  return Math.round(Math.min(remote ? 1280 : 2048, Math.max(640, px)));
}

/** 画面在 <img> 里实际占的矩形（CSS 像素，相对 img 的父元素）。 */
export interface ContentRect {
  left: number;
  top: number;
  width: number;
  height: number;
}
