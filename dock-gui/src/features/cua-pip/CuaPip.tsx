// CUA 悬浮画中画（`index.html?session=<id>&pip=desktop`）：agent 用 cua-driver 操作桌面时，
// 屏幕一角浮着的那扇小窗，放它正在操作的窗口的实时画面（Codex Computer Use 那种）。
//
// 两种样子：
// - 小窗（默认）：只看。画面上按住任何地方拖着走；悬停顶上一截虚化，左上角出关闭、放大。
//   这一轮结束后停一会儿淡出、关窗；鼠标停在上面时不走。
// - 放大：窗口长到屏幕中间一块合适的大小，画面可以直接操作——点击、双击、右键、拖动、滚动、
//   画面下面一条输入条打字（输入法也行），空着时回车、方向键、组合键直接送给窗口；
//   顶栏拖窗口，能钉住别的窗口来看。放大时不自动关，收起回到原来的位置。
//   操作走网关 `desktop/view/input`（能力 `desktopControl`），和桌面面板同一套（desktopInput.ts）。
//
// 共同的：
// - 画面四周一圈原生磨砂（cua_pip.rs 的窗口材质），这一圈是改大小的手柄：边和角都能拖。
// - agent 的一次桌面调用正在跑、鼠标又不在窗口里时，整窗不接鼠标（setIgnoreCursorEvents）：
//   cua-driver 退回前台点击时要是正好点在画中画底下，点击落到真正的窗口上，不被这扇窗吃掉。
//   鼠标在不在窗口里靠轮询系统光标（不接鼠标时收不到移入事件）；用户移进来就恢复。
// - 窗口跟着画面比例：换窗口时面积大致不变，用户拉完大小后按宽度把高度对齐。
// - 远程 Dock 的画面右上角一直标着主机名：别把那台机器的桌面当成本机的。
//
// 窗口（无边框、透明、置顶、磨砂外圈）见 src-tauri/src/cua_pip.rs；什么时候开见 watch.ts。
// 实时画面和光标跟桌面面板共用 desktopFeed。

import { useCallback, useEffect, useRef, useState, type CSSProperties, type PointerEvent } from "react";
import { emit } from "@tauri-apps/api/event";
import { currentMonitor, cursorPosition, getCurrentWindow, LogicalPosition, LogicalSize } from "@tauri-apps/api/window";
import { AppWindow, Loader2, Maximize2, Minimize2, Pin, Server, X, type LucideIcon } from "lucide-react";
import { sameItems, useApp, useDockClient, useDockStore, useGateways, useThreadSelector } from "../../dock/store";
import { usePrefs } from "../../dock/prefs";
import { AgentCursor } from "../../components/AgentCursor";
import { desktopSteps, intentFor } from "../../components/DesktopPanel";
import { pixelBudget, useDesktopFeed, type ContentRect } from "../../components/desktopFeed";
import {
  driverHint,
  listDesktopWindows,
  pinDesktopWindow,
  useDesktopDraft,
  useDesktopInput,
  winParts,
  type DeskWin,
} from "../../components/desktopInput";
import { PIP_DISMISSED, PIP_EXPANDED, type PipTarget } from "./watch";

/** 磨砂外圈的宽度（改大小的手柄）。 */
const RING = 8;
/** 外圈圆角（和 cua_pip.rs 的 RADIUS 一致）；画面圆角 = 外圈圆角 - 圈宽。 */
const RADIUS = 18;
/** 角上的手柄比边宽一点，好抓。 */
const CORNER = 18;
/** 小窗画面区的大小范围（逻辑像素）。放大时上限换成屏幕可用区的 EXPANDED 倍。 */
const MINI = { minW: 220, maxW: 960, minH: 150, maxH: 720 };
const EXPANDED = 0.82;
/** 这一轮结束后停多久再走。 */
const LINGER_MS = 4000;
/** 开出来一直没看到这一轮在跑（记录还没拉下来，或开晚了）：最多等这么久。 */
const FIRST_GRACE_MS = 15000;
/** 淡出动画时长（和下面的 transition 一致）。 */
const FADE_MS = 220;
/** agent 动手时多久看一次鼠标在不在窗口里。 */
const POLL_MS = 120;
/** 用户拉完大小停这么久后按画面比例对齐高度。 */
const SNAP_MS = 400;
/** 放大 / 收起的动画时长。 */
const MORPH_MS = 200;
/** 放大后画面下面输入条的高度。 */
const BAR_H = 46;

type Dir = "North" | "South" | "East" | "West" | "NorthEast" | "NorthWest" | "SouthEast" | "SouthWest";
type Rect = { x: number; y: number; w: number; h: number };
type Limits = { minW: number; maxW: number; minH: number; maxH: number };

/** 外圈手柄：位置、光标形状、拖哪条边。 */
const HANDLES: { dir: Dir; style: CSSProperties; cursor: string }[] = [
  { dir: "North", style: { top: 0, left: CORNER, right: CORNER, height: RING }, cursor: "ns-resize" },
  { dir: "South", style: { bottom: 0, left: CORNER, right: CORNER, height: RING }, cursor: "ns-resize" },
  { dir: "West", style: { left: 0, top: CORNER, bottom: CORNER, width: RING }, cursor: "ew-resize" },
  { dir: "East", style: { right: 0, top: CORNER, bottom: CORNER, width: RING }, cursor: "ew-resize" },
  { dir: "NorthWest", style: { top: 0, left: 0, width: CORNER, height: CORNER }, cursor: "nwse-resize" },
  { dir: "SouthEast", style: { bottom: 0, right: 0, width: CORNER, height: CORNER }, cursor: "nwse-resize" },
  { dir: "NorthEast", style: { top: 0, right: 0, width: CORNER, height: CORNER }, cursor: "nesw-resize" },
  { dir: "SouthWest", style: { bottom: 0, left: 0, width: CORNER, height: CORNER }, cursor: "nesw-resize" },
];

export function CuaPip({ sessionId }: { sessionId: string }) {
  const app = useApp();
  const store = useDockStore();
  const client = useDockClient();
  const steps = useThreadSelector(sessionId, desktopSteps, sameItems);
  const turnId = useThreadSelector(sessionId, (t) => t.turns[t.turns.length - 1]?.id ?? null);
  const running = app.running.has(sessionId);
  const last = steps[steps.length - 1];
  const acting = running && last?.status === "running" ? last : null;
  const { agentCursor: showCursor, cuaPip: enabled } = usePrefs();
  const gateway = new URLSearchParams(location.search).get("gateway") || null;
  const host = useGateways().entries.find((e) => e.id === gateway)?.name ?? null;
  const target: PipTarget = { sessionId, gateway };

  const img = useRef<HTMLImageElement>(null);
  const box = useRef<HTMLDivElement>(null);
  const viewRef = useRef<string | null>(null);
  const pin = useRef<{ pid: number; windowId: number } | null>(null);
  const { frame, hasFrame, state, cursor, pushCursor, reopen, asked } = useDesktopFeed(sessionId, img, box, { pin, viewRef });
  const live = state.kind === "live";

  // 订这个会话（独立窗自己一份 store）。
  useEffect(() => {
    store.select(sessionId);
    store.focus([sessionId]);
  }, [store, sessionId]);

  // ---- 放大 / 收起 ----
  const [expanded, setExpanded] = useState(false);
  const expandedRef = useRef(false);
  expandedRef.current = expanded;
  /** 收起时回到的位置和大小。 */
  const mini = useRef<Rect | null>(null);
  /** 放大时的大小上限（屏幕可用区的一块）。 */
  const bigLimits = useRef<Limits>(MINI);
  const limits = () => (expandedRef.current ? bigLimits.current : MINI);
  /** 画面区以外占的高度：外圈，放大后再加输入条。 */
  const chromeH = () => 2 * RING + (expandedRef.current ? BAR_H : 0);

  // ---- 进场 / 退场 ----
  const [shown, setShown] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [hovered, setHovered] = useState(false);
  const seen = useRef(false);
  useEffect(() => {
    const t = window.setTimeout(() => setShown(true), 16);
    return () => window.clearTimeout(t);
  }, []);
  useEffect(() => {
    if (running) {
      seen.current = true;
      setLeaving(false);
      return;
    }
    // 放大了是用户自己在用：不自动走。
    if (hovered || expanded) return;
    const t = window.setTimeout(() => setLeaving(true), seen.current ? LINGER_MS : FIRST_GRACE_MS);
    return () => window.clearTimeout(t);
  }, [running, hovered, expanded]);
  // 设置里关掉了「悬浮画中画」（偏好跨窗口同步）：开着的这扇也收起。
  useEffect(() => {
    if (!enabled) setLeaving(true);
  }, [enabled]);
  useEffect(() => {
    if (!leaving) return;
    const t = window.setTimeout(() => void getCurrentWindow().close(), FADE_MS + 40);
    return () => window.clearTimeout(t);
  }, [leaving]);

  // ---- agent 动手、鼠标又不在窗口里时不接鼠标 ----
  const busy = !!acting;
  useEffect(() => {
    const win = getCurrentWindow();
    if (!busy) {
      void win.setIgnoreCursorEvents(false).catch(() => {});
      return;
    }
    let alive = true;
    let ignoring: boolean | null = null;
    const tick = async () => {
      try {
        const [c, p, s] = await Promise.all([cursorPosition(), win.outerPosition(), win.outerSize()]);
        const inside = c.x >= p.x && c.x < p.x + s.width && c.y >= p.y && c.y < p.y + s.height;
        if (!alive || ignoring === !inside) return;
        ignoring = !inside;
        await win.setIgnoreCursorEvents(ignoring);
      } catch {
        // 窗口正在关：不管。
      }
    };
    void tick();
    const t = window.setInterval(() => void tick(), POLL_MS);
    return () => {
      alive = false;
      window.clearInterval(t);
      void win.setIgnoreCursorEvents(false).catch(() => {});
    };
  }, [busy]);

  // ---- 窗口跟画面比例 ----
  const fw = frame?.width ?? 0;
  const fh = frame?.height ?? 0;
  const ratio = useRef(0);
  ratio.current = fw && fh ? fw / fh : 0;
  /** 正在放大 / 收起：这段时间不按比例对齐，免得和动画打架。 */
  const morphing = useRef(false);
  // 换了窗口（画面比例变了）：面积大致不变；小窗右下角不动，放大时中心不动。
  useEffect(() => {
    if (!fw || !fh || morphing.current) return;
    const win = getCurrentWindow();
    void (async () => {
      const cur = await windowRect();
      const area = Math.max(1, (cur.w - 2 * RING) * (cur.h - chromeH()));
      const [w, h] = fit(Math.sqrt(area * (fw / fh)), fw / fh, limits());
      const nw = Math.round(w + 2 * RING);
      const nh = Math.round(h + chromeH());
      if (Math.abs(nw - cur.w) < 4 && Math.abs(nh - cur.h) < 4) return;
      const [x, y] = expandedRef.current
        ? [cur.x + (cur.w - nw) / 2, cur.y + (cur.h - nh) / 2]
        : [cur.x + cur.w - nw, cur.y + cur.h - nh];
      await win.setSize(new LogicalSize(nw, nh));
      await win.setPosition(new LogicalPosition(x, y));
    })().catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [fw, fh]);
  // 用户拉完大小：按宽度把高度对齐到画面比例（左上角不动）。自己 setSize 引起的那次差不到 4 像素，不会来回。
  useEffect(() => {
    const win = getCurrentWindow();
    let timer = 0;
    const off = win.onResized(() => {
      window.clearTimeout(timer);
      timer = window.setTimeout(() => {
        const r = ratio.current;
        if (!r || morphing.current) return;
        void (async () => {
          const cur = await windowRect();
          const [w, h] = fit(cur.w - 2 * RING, r, limits());
          const nw = Math.round(w + 2 * RING);
          const nh = Math.round(h + chromeH());
          if (Math.abs(nw - cur.w) < 4 && Math.abs(nh - cur.h) < 4) return;
          await win.setSize(new LogicalSize(nw, nh));
        })().catch(() => {});
      }, SNAP_MS);
    });
    return () => {
      window.clearTimeout(timer);
      void off.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const morph = async (to: Rect) => {
    morphing.current = true;
    try {
      await tween(await windowRect(), to);
    } finally {
      morphing.current = false;
    }
  };

  const expand = async () => {
    const win = getCurrentWindow();
    const cur = await windowRect();
    mini.current = cur;
    const mon = await currentMonitor();
    if (!mon) return;
    const sf = mon.scaleFactor;
    const area = {
      x: mon.workArea.position.x / sf,
      y: mon.workArea.position.y / sf,
      w: mon.workArea.size.width / sf,
      h: mon.workArea.size.height / sf,
    };
    bigLimits.current = { minW: MINI.minW, minH: MINI.minH, maxW: area.w * EXPANDED, maxH: area.h * EXPANDED - BAR_H };
    const r = ratio.current || (cur.w - 2 * RING) / Math.max(1, cur.h - 2 * RING);
    const [w, h] = fit(bigLimits.current.maxW, r, bigLimits.current);
    const nw = Math.round(w + 2 * RING);
    const nh = Math.round(h + 2 * RING + BAR_H);
    expandedRef.current = true;
    setExpanded(true);
    void emit(PIP_EXPANDED, { ...target, expanded: true });
    await morph({ x: area.x + (area.w - nw) / 2, y: area.y + (area.h - nh) / 2, w: nw, h: nh });
    // 要直接打字：窗口拿键盘焦点（开出来时是不抢焦点的）。
    await win.setFocus().catch(() => {});
    draftRef.current?.focus({ preventScroll: true });
  };

  const collapse = async () => {
    expandedRef.current = false;
    setExpanded(false);
    setMenu(false);
    void emit(PIP_EXPANDED, { ...target, expanded: false });
    const back = mini.current;
    if (!back) return;
    // 放大期间可能换了窗口（钉住了别的）：回到原来的面积和右下角，形状按现在的画面比例。
    const r = ratio.current;
    if (!r) return void (await morph(back));
    const area = Math.max(1, (back.w - 2 * RING) * (back.h - 2 * RING));
    const [w, h] = fit(Math.sqrt(area * r), r, MINI);
    const nw = Math.round(w + 2 * RING);
    const nh = Math.round(h + 2 * RING);
    await morph({ x: back.x + back.w - nw, y: back.y + back.h - nh, w: nw, h: nh });
  };

  // ---- 光标层铺在画面本身上（object-contain 的留白不算） ----
  const [content, setContent] = useState<ContentRect | null>(null);
  const measure = useCallback(() => {
    const el = img.current;
    if (!el || !el.naturalWidth || !el.naturalHeight) return;
    const scale = Math.min(el.clientWidth / el.naturalWidth, el.clientHeight / el.naturalHeight);
    const width = el.naturalWidth * scale;
    const height = el.naturalHeight * scale;
    const next = {
      left: el.offsetLeft + (el.clientWidth - width) / 2,
      top: el.offsetTop + (el.clientHeight - height) / 2,
      width,
      height,
    };
    setContent((prev) =>
      prev && Object.keys(next).every((k) => Math.abs(prev[k as keyof ContentRect] - next[k as keyof ContentRect]) < 0.5)
        ? prev
        : next,
    );
    // 窗口变大了（放大、用户拉大）：要一张更清楚的。
    const need = pixelBudget(box.current, !!client.gatewayId);
    if (asked.current > 0 && need > asked.current * 1.25) {
      asked.current = need;
      reopen();
    }
  }, [asked, reopen, client]);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [measure]);

  // agent 正在做的像素点击：光标先滑过去，做完网关再校准。
  const intent = acting && frame ? intentFor(steps, frame) : null;
  const intentKey = intent ? `${acting?.id}:${intent.left.toFixed(3)}:${intent.top.toFixed(3)}` : null;
  useEffect(() => {
    if (!intent || !acting) return;
    pushCursor({ x: intent.left, y: intent.top, action: "move", label: acting.verb, keys: [] });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [intentKey]);

  // ---- 放大后在画面上操作 ----
  const [hint, setHint] = useState<string | null>(null);
  useEffect(() => {
    if (!hint) return;
    const t = window.setTimeout(() => setHint(null), 3000);
    return () => window.clearTimeout(t);
  }, [hint]);
  const canControl = !!client.capabilities.desktopControl;
  const control = expanded && canControl && live && hasFrame;
  const draftRef = useRef<HTMLInputElement>(null);
  const input = useDesktopInput({
    img,
    viewRef,
    frame,
    enabled: control,
    onHint: setHint,
    onPress: () => draftRef.current?.focus({ preventScroll: true }),
  });
  const { draft, setDraft, submit, onKeyDown: onDraftKey } = useDesktopDraft(input, control);

  // 钉住别的窗口来看（放大时）。
  const [menu, setMenu] = useState(false);
  const [wins, setWins] = useState<DeskWin[] | null>(null);
  const [pinned, setPinned] = useState(false);
  const openMenu = () => {
    setMenu(true);
    setWins(null);
    listDesktopWindows(sessionId).then(setWins, (e) => {
      setHint(driverHint(e));
      setWins([]);
    });
  };
  const choose = (next: { pid: number; windowId: number } | null) => {
    pin.current = next;
    setPinned(!!next);
    setMenu(false);
    const id = viewRef.current;
    if (id) pinDesktopWindow(id, next).catch((e) => setHint(driverHint(e)));
  };

  // ---- 拖动 / 改大小：直接交给系统（按下就开始，不靠 data-tauri-drag-region 只认自身元素） ----
  const startMove = (e: PointerEvent<HTMLElement>) => {
    if (e.button !== 0 || (e.target as HTMLElement).closest("button")) return;
    e.preventDefault();
    void getCurrentWindow()
      .startDragging()
      .catch(() => {});
  };
  const startResize = (dir: Dir) => (e: PointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    void getCurrentWindow()
      .startResizeDragging(dir)
      .catch(() => {});
  };

  const dismiss = () => {
    void emit(PIP_DISMISSED, { ...target, turnId });
    setLeaving(true);
  };

  const message = state.kind === "no_window" || state.kind === "capture_failed" || state.kind === "error" ? state.message : null;
  const label = frame?.label || "";
  const bar = hovered || expanded;

  return (
    <div
      className="theme-keep relative h-full w-full select-none"
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      {/* 磨砂外圈上的手柄（外圈本身是窗口的原生材质）。 */}
      {HANDLES.map((h) => (
        <div key={h.dir} className="absolute z-30" style={{ ...h.style, cursor: h.cursor }} onPointerDown={startResize(h.dir)} />
      ))}

      <div
        className={`absolute overflow-hidden bg-black/50 transition-[opacity,transform,box-shadow] duration-200 ease-out ${
          shown && !leaving ? "scale-100 opacity-100" : "scale-[0.97] opacity-0"
        } ${acting ? "shadow-[0_0_0_1.5px_var(--color-accent)]" : "shadow-[0_0_0_0.5px_rgba(255,255,255,0.14)]"}`}
        style={{ inset: RING, borderRadius: RADIUS - RING }}
      >
        {/* 画面：小窗时按住拖窗口，放大后是操作面。 */}
        <div
          ref={box}
          className="absolute inset-x-0 top-0"
          style={{ bottom: expanded ? BAR_H : 0 }}
          onPointerDown={expanded ? input.pointerDown : startMove}
          onPointerUp={expanded ? input.pointerUp : undefined}
          onWheel={expanded ? input.wheel : undefined}
          onContextMenu={(e) => expanded && e.preventDefault()}
        >
          <img
            ref={img}
            alt=""
            draggable={false}
            onLoad={measure}
            className={`pointer-events-none absolute inset-0 h-full w-full object-contain transition-[opacity,filter] duration-200 ${
              hasFrame ? "" : "invisible"
            } ${hasFrame && !live ? "opacity-50 grayscale" : ""}`}
          />
          {showCursor && hasFrame && live && content && <AgentCursor event={cursor} rect={content} />}
        </div>

        {!hasFrame && (
          <div
            style={{ bottom: expanded ? BAR_H : 0 }}
            className="pointer-events-none absolute inset-x-0 top-0 flex items-center justify-center px-6 text-center text-xs text-white/60">
            {message ?? <Loader2 size={18} className="animate-spin text-white/50" />}
          </div>
        )}

        {/* 顶上一截虚化（往下渐隐）：小窗悬停才出，放大后一直在。 */}
        <div
          className={`pointer-events-none absolute inset-x-0 top-0 h-16 bg-gradient-to-b from-black/45 to-transparent backdrop-blur-md transition-opacity duration-150 [mask-image:linear-gradient(to_bottom,black_45%,transparent)] ${
            bar ? "opacity-100" : "opacity-0"
          }`}
        />
        {/* 顶栏：放大后按住空白处拖窗口。 */}
        <div
          onPointerDown={expanded ? startMove : undefined}
          className={`absolute inset-x-0 top-0 flex h-11 items-center gap-0.5 px-2 transition-opacity duration-150 ${
            bar ? "opacity-100" : "opacity-0"
          } ${expanded ? "" : "pointer-events-none"}`}
        >
          <span className={`flex items-center gap-0.5 ${bar ? "pointer-events-auto" : ""}`}>
            <PipButton icon={X} label="关闭画中画" onClick={dismiss} />
            {expanded ? (
              <PipButton icon={Minimize2} label="收起成小窗" onClick={() => void collapse()} />
            ) : (
              <PipButton icon={Maximize2} label="放大，直接操作" onClick={() => void expand()} />
            )}
          </span>
          {expanded ? (
            <span className="min-w-0 flex-1 truncate px-2 text-center text-[12px] font-medium text-white/80">
              {pinned || frame?.source === "pin" ? `钉住 · ${label}` : label}
            </span>
          ) : (
            <span className="flex-1" />
          )}
          {expanded && canControl && (
            <PipButton icon={pinned ? Pin : AppWindow} label={pinned ? "已钉住窗口" : "钉住窗口"} onClick={() => (menu ? setMenu(false) : openMenu())} />
          )}
        </div>

        {/* 远程 Dock：右上角一直标着是哪台机器的桌面。 */}
        {gateway && (
          <span
            className={`pointer-events-none absolute top-2.5 flex max-w-[40%] items-center gap-1 rounded-full bg-black/55 px-2 py-0.5 text-[11px] font-medium text-white/85 backdrop-blur-md ${
              expanded && canControl ? "right-11" : "right-2"
            }`}
          >
            <Server size={11} className="shrink-0" />
            <span className="truncate">{host ?? "远程 Dock"}</span>
          </span>
        )}

        {menu && (
          <div className="absolute right-2 top-11 z-20 flex max-h-80 w-72 flex-col overflow-hidden rounded-[10px] bg-[#2c2c2ef2] py-1 shadow-[0_10px_30px_rgba(0,0,0,0.4)] ring-1 ring-white/10 backdrop-blur-md">
            <button type="button" onClick={() => choose(null)} className="px-3 py-1.5 text-left text-[12px] text-white/80 hover:bg-white/10">
              跟随 agent 操作的窗口
            </button>
            <div className="mx-2 my-1 h-px bg-white/10" />
            <div className="thin-scroll flex min-h-0 flex-col overflow-y-auto">
              {wins === null ? (
                <span className="px-3 py-2 text-[12px] text-white/50">正在列出窗口…</span>
              ) : wins.length === 0 ? (
                <span className="px-3 py-2 text-[12px] text-white/50">没有可钉的窗口</span>
              ) : (
                wins.map((w) => {
                  const on = pin.current?.pid === w.pid && pin.current.windowId === w.windowId;
                  const { app: name, title } = winParts(w);
                  return (
                    <button
                      key={`${w.pid}:${w.windowId}`}
                      type="button"
                      onClick={() => choose(w)}
                      className={`flex w-full shrink-0 flex-col items-start gap-0.5 px-3 py-1.5 text-left hover:bg-white/10 ${on ? "bg-white/10" : ""}`}
                    >
                      <span className={`w-full truncate text-[13px] font-medium leading-5 ${on ? "text-accent" : "text-white/90"}`}>{name}</span>
                      {title && <span className="w-full truncate text-[11px] leading-4 text-white/50">{title}</span>}
                    </button>
                  );
                })
              )}
            </div>
          </div>
        )}

        {/* agent 正在做的那一步。 */}
        {acting && live && (
          <div
            style={{ bottom: (expanded ? BAR_H : 0) + 8 }}
            className="enter-up pointer-events-none absolute left-2 flex max-w-[calc(100%-16px)] items-center gap-1.5 rounded-full bg-[#1c1c1ed9] py-1 pl-2 pr-2.5 shadow-[0_4px_14px_rgba(0,0,0,0.25)]">
            <span className="relative size-1.5 shrink-0">
              <span className="pulse-halo absolute inset-0 rounded-full bg-accent" />
              <span className="absolute inset-0 rounded-full bg-accent" />
            </span>
            <span className="min-w-0 truncate text-[11px] text-white/85">
              {acting.verb}
              {acting.detail && <span className="text-white/55"> {acting.detail}</span>}
            </span>
          </div>
        )}

        {/* 操作没送出去：画面底部提示一下，3 秒后消失。 */}
        {hint && (
          <div
            style={{ bottom: (expanded ? BAR_H : 0) + 8 }}
            className="enter-up pointer-events-none absolute left-1/2 max-w-[80%] -translate-x-1/2 truncate rounded-full bg-[#3a2a00e6] px-3 py-1 text-[11px] text-[#ffd479]">
            {hint}
          </div>
        )}

        {/* 放大后：画面下面的输入条。 */}
        {expanded && (
          <form
            className="absolute inset-x-0 bottom-0 flex items-center gap-2 border-t border-white/10 bg-[#1c1c1e] px-2.5"
            style={{ height: BAR_H }}
            onSubmit={(e) => {
              e.preventDefault();
              submit();
            }}
          >
            <input
              ref={draftRef}
              value={draft}
              disabled={!control}
              onChange={(e) => setDraft(e.target.value)}
              onKeyDown={onDraftKey}
              placeholder={
                control
                  ? "打字后回车送出。空着按回车或组合键，会直接送给窗口"
                  : !canControl
                    ? "这台 Dock 不支持在画面上操作"
                    : "等画面出来后再打字"
              }
              aria-label="送到这个窗口的文字"
              className="h-8 min-w-0 flex-1 select-text rounded-lg bg-white/10 px-3 text-[13px] text-white outline-none ring-1 ring-white/10 placeholder:text-white/40 focus:ring-accent disabled:opacity-50"
            />
            <button
              type="submit"
              disabled={!control || draft.length === 0}
              className="motion-colors h-8 shrink-0 rounded-lg bg-accent px-3 text-[12px] font-medium text-white disabled:opacity-40"
            >
              发送
            </button>
          </form>
        )}
      </div>
    </div>
  );
}

/** 当前窗口的位置和大小（逻辑像素）。 */
async function windowRect(): Promise<Rect> {
  const win = getCurrentWindow();
  const sf = await win.scaleFactor();
  const size = (await win.innerSize()).toLogical(sf);
  const pos = (await win.outerPosition()).toLogical(sf);
  return { x: pos.x, y: pos.y, w: size.width, h: size.height };
}

/** 窗口从一处平滑长到另一处（逐帧 setSize / setPosition，缓出）。 */
async function tween(from: Rect, to: Rect) {
  const win = getCurrentWindow();
  const t0 = performance.now();
  for (;;) {
    const t = Math.min(1, (performance.now() - t0) / MORPH_MS);
    const k = 1 - (1 - t) ** 3;
    const at = (a: number, b: number) => a + (b - a) * k;
    await Promise.all([
      win.setSize(new LogicalSize(Math.round(at(from.w, to.w)), Math.round(at(from.h, to.h)))),
      win.setPosition(new LogicalPosition(Math.round(at(from.x, to.x)), Math.round(at(from.y, to.y)))),
    ]);
    if (t >= 1) return;
    await new Promise((r) => requestAnimationFrame(r));
  }
}

/** 按比例把画面区夹进大小范围：先按宽算高，超了再反过来。 */
function fit(width: number, ratio: number, l: Limits): [number, number] {
  let w = width;
  let h = w / ratio;
  if (h > l.maxH) [h, w] = [l.maxH, l.maxH * ratio];
  if (w > l.maxW) [w, h] = [l.maxW, l.maxW / ratio];
  if (h < l.minH) [h, w] = [l.minH, l.minH * ratio];
  if (w < l.minW) [w, h] = [l.minW, l.minW / ratio];
  return [Math.min(l.maxW, w), Math.min(l.maxH, h)];
}

function PipButton({ icon: Icon, label, onClick }: { icon: LucideIcon; label: string; onClick: () => void }) {
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      onClick={onClick}
      className="motion-colors flex size-7 shrink-0 items-center justify-center rounded-full text-white/90 hover:bg-white/20 hover:text-white"
    >
      <Icon size={15} strokeWidth={2.2} />
    </button>
  );
}
