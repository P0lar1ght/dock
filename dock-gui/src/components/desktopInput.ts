// 在桌面实时画面上操作：点击、双击、右键、拖动、滚动、打字、按键，经网关 `desktop/view/input`
// 打到最近一帧的那个窗口；以及钉住窗口（`desktop/view/windows` / `pin`）。
// 桌面面板（DesktopPanel 的 LiveView）和放大后的 CUA 画中画（CuaPip）共用。
//
// 能力 `desktopControl`。坐标是这一帧的像素；事件带上这一帧的 pid / windowId / 宽高，
// 网关和当前帧对不上就回 `not_ready`，不点。发送排成一条队：单击先占住队列等 220ms，
// 这段里的打字排在点击后面，双击则改发双击；一次滑动的滚轮先加在一起再送。

import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type PointerEvent, type RefObject, type WheelEvent } from "react";
import { currentClient } from "../dock/client";
import { matches, SHORTCUTS } from "../dock/shortcuts";
import type { LiveFrame } from "./desktopFeed";

export interface DeskWin {
  pid: number;
  windowId: number;
  app: string | null;
  title: string | null;
}

export interface DesktopInput {
  pointerDown: (e: PointerEvent<HTMLElement>) => void;
  pointerUp: (e: PointerEvent<HTMLElement>) => void;
  wheel: (e: WheelEvent<HTMLElement>) => void;
  /** 送一段文字：点完后的第一段落在点击的位置，之后接着光标打。 */
  sendText: (text: string) => void;
  /** 送一个按键（带修饰键）。 */
  sendKey: (e: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">) => void;
  /** 把攒着的滚动先送出去（打字、按键之前）。 */
  flushScroll: () => void;
}

export function useDesktopInput({
  img,
  viewRef,
  frame,
  enabled,
  onHint,
  onPress,
}: {
  img: RefObject<HTMLImageElement | null>;
  /** 当前视图 id（useDesktopFeed 的 viewRef）。 */
  viewRef: RefObject<string | null>;
  frame: LiveFrame | null;
  /** 现在能不能操作（有能力、有画面、轮到用户）。 */
  enabled: boolean;
  /** 送出去的结果：成功 `null`，失败一句话。 */
  onHint: (hint: string | null) => void;
  /** 左键按下（要把键盘焦点挪到输入处时用）。 */
  onPress?: () => void;
}): DesktopInput {
  const frameRef = useRef<LiveFrame | null>(frame);
  frameRef.current = frame;
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  const hintRef = useRef(onHint);
  hintRef.current = onHint;
  const down = useRef<{ x: number; y: number } | null>(null);
  const clickTimer = useRef<(() => void) | null>(null);
  const scrollAcc = useRef<{ x: number; y: number; dx: number; dy: number; shot: Record<string, unknown> } | null>(null);
  const scrollTimer = useRef(0);
  const scrollBusy = useRef(false);
  const tail = useRef(Promise.resolve());
  const lastPoint = useRef<{ x: number; y: number } | null>(null);

  useEffect(
    () => () => {
      clickTimer.current?.();
      clickTimer.current = null;
      window.clearTimeout(scrollTimer.current);
      scrollAcc.current = null;
    },
    [],
  );

  const enqueue = useCallback((job: () => Promise<void>) => {
    tail.current = tail.current.then(job);
  }, []);
  const deliver = useCallback(
    (event: Record<string, unknown>) => {
      const id = viewRef.current;
      if (!id) return Promise.resolve();
      return currentClient()
        .call("desktop/view/input", { viewId: id, event })
        .then(
          () => hintRef.current(null),
          (e) => hintRef.current(driverHint(e)),
        );
    },
    [viewRef],
  );
  const send = useCallback((event: Record<string, unknown>) => enqueue(() => deliver(event)), [deliver, enqueue]);

  const at = (e: { clientX: number; clientY: number }) => {
    const el = img.current;
    const shot = frameRef.current;
    if (!el || !shot?.width || !shot.height) return null;
    return pointOnFrame(e, el, shot.width, shot.height);
  };

  // 一次滑动里的滚轮事件先加在一起。上一轮还没回来时继续累加，回来后再发一轮，避免一点一点地等。
  const kickScroll = () => {
    if (scrollBusy.current) return;
    const acc = scrollAcc.current;
    if (!acc || (!acc.dx && !acc.dy) || !enabledRef.current) return;
    scrollAcc.current = null;
    scrollBusy.current = true;
    void deliver({ type: "scroll", x: acc.x, y: acc.y, dx: acc.dx, dy: acc.dy, ...acc.shot }).then(() => {
      scrollBusy.current = false;
      kickScroll();
    });
  };
  const flushScroll = () => {
    window.clearTimeout(scrollTimer.current);
    kickScroll();
  };

  const pointerDown = (e: PointerEvent<HTMLElement>) => {
    if (!enabled) return;
    clickTimer.current?.();
    clickTimer.current = null;
    const p = at(e);
    if (!p) return;
    down.current = p;
    e.currentTarget.setPointerCapture(e.pointerId);
    if (e.button === 0 && !(e.ctrlKey && !e.metaKey)) onPress?.();
  };

  const pointerUp = (e: PointerEvent<HTMLElement>) => {
    if (!enabled) return;
    flushScroll();
    const start = down.current;
    down.current = null;
    const p = at(e) ?? start;
    if (!start || !p) return;
    const shot = frameFields(frameRef.current);
    lastPoint.current = p;
    const right = e.button === 2 || (e.button === 0 && e.ctrlKey && !e.metaKey);
    if (right) {
      send({ type: "click", ...p, button: "right", count: 1, ...shot });
      return;
    }
    if (e.button !== 0) return;
    if (Math.hypot(p.x - start.x, p.y - start.y) >= 8) {
      clickTimer.current?.();
      clickTimer.current = null;
      send({ type: "drag", x: start.x, y: start.y, toX: p.x, toY: p.y, ...shot });
      return;
    }
    if (e.detail >= 2) {
      clickTimer.current?.();
      clickTimer.current = null;
      send({ type: "click", ...p, button: "left", count: 2, ...shot });
      return;
    }
    // 单击先占住发送队列等 220ms：这段里的打字会排在点击后面，双击则改发双击。
    enqueue(
      () =>
        new Promise<void>((resolve) => {
          const timer = window.setTimeout(() => {
            clickTimer.current = null;
            if (!enabledRef.current) {
              resolve();
              return;
            }
            void deliver({ type: "click", ...p, button: "left", count: 1, ...shot }).then(resolve);
          }, 220);
          clickTimer.current = () => {
            window.clearTimeout(timer);
            resolve();
          };
        }),
    );
  };

  const wheel = (e: WheelEvent<HTMLElement>) => {
    if (!enabled) return;
    const p = at(e);
    if (!p) return;
    e.preventDefault();
    // 行模式、页模式的 delta 比像素小很多，先换成大约相当的像素再累加。
    const unit = e.deltaMode === 1 ? 32 : e.deltaMode === 2 ? 400 : 1;
    const dx = e.deltaX * unit;
    const dy = e.deltaY * unit;
    if (!dx && !dy) return;
    const acc = scrollAcc.current;
    if (acc) {
      acc.dx += dx;
      acc.dy += dy;
      acc.x = p.x;
      acc.y = p.y;
    } else {
      scrollAcc.current = { x: p.x, y: p.y, dx, dy, shot: frameFields(frameRef.current) };
    }
    window.clearTimeout(scrollTimer.current);
    scrollTimer.current = window.setTimeout(kickScroll, scrollBusy.current ? 0 : 40);
  };

  const sendText = (text: string) => {
    if (!text || !enabledRef.current) return;
    // 只有点完之后的第一段字带坐标（驱动先按这个位置把输入框点成焦点）；之后接着光标打，
    // 每段都带的话每次都会重新聚焦，光标被挪回点击处，换行后再打的字跑到前面去。
    const point = lastPoint.current;
    lastPoint.current = null;
    flushScroll();
    send({ type: "text", text, ...frameFields(frameRef.current), ...(point ? { x: point.x, y: point.y } : {}) });
  };

  const sendKey = (e: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">) => {
    if (!enabledRef.current) return;
    flushScroll();
    send({ type: "key", key: e.key, modifiers: keyMods(e), ...frameFields(frameRef.current) });
  };

  return { pointerDown, pointerUp, wheel, sendText, sendKey, flushScroll };
}

/**
 * 画面下面的输入条：打字后回车送出（落在上次点击的位置）。输入条空着时回车、方向键、功能键
 * 直接当按键送给窗口；⌘ / ⌥ 组合键也直接送（复制粘贴、全选、撤销留在输入条里）。
 */
export function useDesktopDraft(input: DesktopInput, enabled: boolean) {
  const [draft, setDraft] = useState("");
  const submit = () => {
    if (!draft || !enabled) return;
    setDraft("");
    input.sendText(draft);
  };
  const onKeyDown = (e: KeyboardEvent<HTMLInputElement>) => {
    if (e.nativeEvent.isComposing || e.key === "Process") return;
    if (["Meta", "Control", "Alt", "Shift"].includes(e.key)) return;
    // 侧栏、设置这些留给应用。复制粘贴留在输入条里。
    if (SHORTCUTS.some((s) => !s.fixed && matches(e.nativeEvent, s.id))) return;
    const command = e.metaKey || e.ctrlKey;
    if (command && !e.altKey && "acvxz".includes(e.key.toLowerCase())) return;
    const combo = command || e.altKey || e.shiftKey;
    if (e.key === "Enter") {
      e.preventDefault();
      if (!combo && draft !== "") submit();
      else input.sendKey(e);
      return;
    }
    if ((command || e.altKey) && e.key.length > 0) {
      e.preventDefault();
      input.sendKey(e);
      return;
    }
    // 输入条空着时，回车、方向键、功能键直接送给窗口。有字时留给输入条编辑。
    if (draft !== "" || !windowKey(e.key)) return;
    e.preventDefault();
    input.sendKey(e);
  };
  return { draft, setDraft, submit, onKeyDown };
}

/** 列出可钉的窗口（跳过 Dock 自己和系统界面）。 */
export function listDesktopWindows(sessionId: string): Promise<DeskWin[]> {
  return currentClient()
    .call<{ windows: DeskWin[] }>("desktop/view/windows", { threadId: sessionId })
    .then((r) => r.windows);
}

/** 钉住这个窗口；`null` = 松开，回到「agent 的窗口，否则最前面的窗口」。 */
export function pinDesktopWindow(viewId: string, next: { pid: number; windowId: number } | null): Promise<unknown> {
  const args: Record<string, unknown> = { viewId };
  if (next) {
    args.pid = next.pid;
    args.windowId = next.windowId;
  }
  return currentClient().call("desktop/view/pin", args);
}

/** 输入处空着时，这些键送给窗口，不留在输入处。 */
export function windowKey(key: string): boolean {
  return (
    key === "Enter" ||
    key === "Escape" ||
    key === "Tab" ||
    key === "Backspace" ||
    key === "Delete" ||
    key === "Home" ||
    key === "End" ||
    key === "PageUp" ||
    key === "PageDown" ||
    key.startsWith("Arrow") ||
    /^F\d{1,2}$/.test(key)
  );
}

/** 操作失败留在画面上，不写进侧栏的项目列表。驱动的长 JSON 收成一句。 */
export function driverHint(e: unknown): string {
  let raw = e instanceof Error ? e.message : String(e);
  raw = raw.replace(/^desktop\/view\/[a-z]+:\s*/i, "");
  if (raw.includes("minimized_or_hidden_window")) return "这个窗口在后台或被最小化，后台点不到";
  if (raw.includes("画面已经换了") || raw.includes("还没有画面")) return "画面刚换过，请再点一次";
  const line = raw
    .split("\n")
    .map((s) => s.trim())
    .find((s) => s && !s.startsWith("{"));
  const text = line ?? "操作没送出去";
  return text.length > 72 ? `${text.slice(0, 72)}…` : text;
}

/** 应用名一行、窗口标题一行。标题和应用名一样就不重复。 */
export function winParts(w: { app: string | null; title: string | null }): { app: string; title: string } {
  const app = cleanLabel(w.app);
  const title = cleanLabel(w.title);
  return {
    app: app || title || "未命名窗口",
    title: title && title !== app ? title : "",
  };
}

function cleanLabel(value: string | null): string {
  if (!value) return "";
  return value.replace(/\s+/g, " ").trim();
}

/** 点下去时那一帧的身份。网关拿它和当前帧对，对不上就不点。 */
function frameFields(frame: LiveFrame | null): Record<string, unknown> {
  if (!frame) return {};
  const out: Record<string, unknown> = { width: frame.width, height: frame.height };
  if (frame.pid !== null) out.pid = frame.pid;
  if (frame.windowId !== null) out.windowId = frame.windowId;
  return out;
}

/** 指针在画面上的位置，换成这一帧的像素。点在留白上就没有。 */
function pointOnFrame(
  e: { clientX: number; clientY: number },
  el: HTMLImageElement,
  width: number,
  height: number,
): { x: number; y: number } | null {
  if (!el.naturalWidth || !el.naturalHeight) return null;
  const rect = el.getBoundingClientRect();
  const scale = Math.min(rect.width / el.naturalWidth, rect.height / el.naturalHeight);
  const shownW = el.naturalWidth * scale;
  const shownH = el.naturalHeight * scale;
  const left = rect.left + (rect.width - shownW) / 2;
  const top = rect.top + (rect.height - shownH) / 2;
  const x = ((e.clientX - left) / shownW) * width;
  const y = ((e.clientY - top) / shownH) * height;
  if (x < 0 || y < 0 || x > width || y > height) return null;
  return { x: Math.round(x), y: Math.round(y) };
}

function keyMods(e: { metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }): string[] {
  const mods: string[] = [];
  if (e.metaKey) mods.push("cmd");
  if (e.ctrlKey) mods.push("ctrl");
  if (e.altKey) mods.push("alt");
  if (e.shiftKey) mods.push("shift");
  return mods;
}
