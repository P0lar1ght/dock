// HTML 卡片：画板上的 Excalidraw `embeddable` 元素（link = dock-card://<卡片 id>），
// 用 renderEmbeddable 画我们自己的沙箱 iframe（只开 allow-scripts，不同源）。
//
// - 页面和数据经只给界面用的 `canvas_card` 取，页面里 `dock.setData` 经 `canvas_card_data` 存；
// - 元素 customData.dockCard 的 `v`（最新版）/ `d`（数据版）变了才重取：只换数据就把新数据推给页面，不重载；
// - 选中卡片（或卡片报错、页面想发话）时，卡片下方浮一条操作栏：版本下拉 / 回滚、铺满面板、导出；
// - 报错和 `dock.send` 都只在外层显示，用户点了才经 `ui/message` 发给 Agent；报错、被沙箱拦下的资源、
//   用户在页面里改了数据，另外经 `ui/update-model-context` 进 Agent 下一步的上下文（contextLines）；
// - 截图 / 导出视频时卡片画成页面的样子：页面经桥给自己画一张近似图（cardSnap.ts；cardShots / swapCards）。

import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { buildDoc, fileName, fixPrompt, fromCard, libNames, sendPrompt, type FromCard } from "./cardDoc";
import { SNAP_SCRIPT } from "./cardSnap";

/* eslint-disable @typescript-eslint/no-explicit-any */

export const CARD_LINK = "dock-card://";

export interface CardInfo {
  id: string;
  title: string;
  v: number;
  d: number;
}

export interface CardVersion {
  n: number;
  note: string;
  createdMs: number;
  bytes: number;
}

export interface CardMeta {
  id: string;
  title: string;
  versions: CardVersion[];
}

interface Entry {
  meta: CardMeta;
  /** 正在显示的版本（看旧版时不是最新）。 */
  version: number;
  latest: number;
  html: string;
  data: unknown;
  /** 正在看的旧版；看最新为 null。 */
  preview: number | null;
  loading: boolean;
  error: string | null;
  /** 取的时候元素上的 v / d：再变才重取。 */
  seenV: number;
  seenD: number;
}

export interface RuntimeError {
  version: number;
  message: string;
  line: number | null;
  col: number | null;
}

export function cardInfo(el: any): CardInfo | null {
  const c = el?.customData?.dockCard;
  if (!c || typeof c.id !== "string" || !c.id) return null;
  return { id: c.id, title: String(c.title ?? ""), v: Number(c.v) || 0, d: Number(c.d) || 0 };
}

export const isCardLink = (link: string | null | undefined): boolean => typeof link === "string" && link.startsWith(CARD_LINK);

// ---- 随包带的库（`dock:lib/<名字>`，离线可用） ----

const LIBS: Record<string, () => Promise<string>> = {
  "chart.js": () => import("../node_modules/chart.js/dist/chart.umd.min.js?raw").then((m) => m.default),
};
const libCache = new Map<string, Promise<string | null>>();

function toBase64(text: string): string {
  const bytes = new TextEncoder().encode(text);
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

async function libUrls(names: readonly string[]): Promise<Map<string, string>> {
  const out = new Map<string, string>();
  await Promise.all(
    names.map(async (name) => {
      const load = LIBS[name];
      if (!load) return;
      let p = libCache.get(name);
      if (!p) {
        p = load().then(
          (src) => `data:text/javascript;base64,${toBase64(src)}`,
          () => null,
        );
        libCache.set(name, p);
      }
      const url = await p;
      if (url) out.set(name, url);
    }),
  );
  return out;
}

/** 页面给自己截图的脚本（cardSnap.ts）：要截图时才交给页面，页面平时不加载。 */
let snapLib: string | null = null;
function snapLibUrl(): Promise<string | null> {
  snapLib ??= `data:text/javascript;base64,${toBase64(SNAP_SCRIPT)}`;
  return Promise.resolve(snapLib);
}

/** 卡片能取资源的 CDN（同服务端声明的 CSP），提示里讲给 Agent 听。 */
export const CARD_CDNS = "cdn.jsdelivr.net / unpkg.com / cdnjs.cloudflare.com / esm.sh";

/** 不认识的 `dock:lib/` 库名（提示用）。 */
export const unknownLibs = (html: string): string[] => libNames(html).filter((n) => !LIBS[n]);

/** 自包含 HTML（导出用）：库内联成 data: URL，数据写在桥里。 */
export async function selfContained(html: string, data: unknown): Promise<string> {
  return buildDoc(html, data, await libUrls(libNames(html)));
}

// ---- 卡片状态（几个视图共用：画板上那份、铺满面板那份、操作栏） ----

type Call = (name: string, args: Record<string, unknown>) => Promise<Record<string, any>>;

const latestOf = (meta: CardMeta | undefined): number => meta?.versions?.[meta.versions.length - 1]?.n ?? 0;

class Cards {
  private entries = new Map<string, Entry>();
  private listeners = new Set<() => void>();
  private tick = 0;
  private saveTimers = new Map<string, number>();
  readonly errors = new Map<string, RuntimeError>();
  readonly offers = new Map<string, string>();
  /** 被沙箱拦下的资源（每张卡片最多记 5 个）。 */
  readonly blocked = new Map<string, string[]>();
  /** 用户在页面里改过数据的时刻（Agent 再改这张卡片就清掉）。 */
  readonly touched = new Map<string, number>();
  private frames = new Map<string, Set<HTMLIFrameElement>>();
  private snapWaits = new Map<string, (m: Extract<FromCard, { type: "snap" }>) => void>();
  private snapSeq = 0;
  full: { card: string; element: string } | null = null;
  /** 由画布界面接上：调服务器工具。 */
  call: Call | null = null;
  /** 只读预览（内联）：页面里改的数据不存。 */
  readOnly: () => boolean = () => false;

  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };
  getTick = () => this.tick;
  private emit() {
    this.tick++;
    for (const fn of this.listeners) fn();
  }

  entry(id: string): Entry | undefined {
    return this.entries.get(id);
  }

  /** 元素上的 v / d 变了（或还没取过）就去取。 */
  ensure(info: CardInfo) {
    const e = this.entries.get(info.id);
    if (e && (e.loading || (e.seenV === info.v && e.seenD === info.d))) return;
    if (e?.preview != null && e.seenV === info.v) return;
    void this.load(info.id, null, info);
  }

  /** 取一版（null = 最新）。 */
  async load(id: string, version: number | null, info?: CardInfo) {
    const prev = this.entries.get(id);
    if (!this.call) return;
    this.entries.set(id, {
      ...(prev ?? { meta: { id, title: info?.title ?? "", versions: [] }, version: 0, latest: 0, html: "", data: null, preview: null, error: null }),
      loading: true,
      seenV: info?.v ?? prev?.seenV ?? 0,
      seenD: info?.d ?? prev?.seenD ?? 0,
    });
    this.emit();
    try {
      const r = await this.call("canvas_card", version ? { card: id, version } : { card: id });
      const meta = r.card as CardMeta;
      const latest = latestOf(meta);
      const cur = this.entries.get(id)!;
      if (cur.version !== r.version || cur.html !== r.html) {
        this.errors.delete(id);
        this.blocked.delete(id);
      }
      // Agent 改过这张卡片（元素上的 v / d 变了）：用户改数据那件事它已经接上了。
      if (info && (info.v !== prev?.seenV || info.d !== prev?.seenD)) this.touched.delete(id);
      this.entries.set(id, {
        ...cur,
        meta,
        version: Number(r.version) || latest,
        latest,
        html: String(r.html ?? ""),
        data: r.data ?? null,
        preview: version && version !== latest ? version : null,
        loading: false,
        error: null,
      });
    } catch (e) {
      const cur = this.entries.get(id)!;
      this.entries.set(id, { ...cur, loading: false, error: String((e as Error)?.message ?? e) });
    }
    this.emit();
  }

  /** 页面里 `dock.setData`：本地先换，停 400ms 再存（只读预览不存）。 */
  setData(id: string, data: unknown) {
    const cur = this.entries.get(id);
    if (cur) this.entries.set(id, { ...cur, data });
    this.touched.set(id, Date.now());
    this.emit();
    if (this.readOnly() || !this.call) return;
    const old = this.saveTimers.get(id);
    if (old) window.clearTimeout(old);
    this.saveTimers.set(
      id,
      window.setTimeout(() => {
        this.saveTimers.delete(id);
        void this.call?.("canvas_card_data", { card: id, data }).catch(() => {});
      }, 400),
    );
  }

  setError(id: string, err: RuntimeError | null) {
    if (err) this.errors.set(id, err);
    else this.errors.delete(id);
    this.emit();
  }

  setOffer(id: string, text: string | null) {
    if (text) this.offers.set(id, text);
    else this.offers.delete(id);
    this.emit();
  }

  setBlocked(id: string, uri: string | null) {
    if (uri === null) this.blocked.delete(id);
    else {
      const list = this.blocked.get(id) ?? [];
      if (list.includes(uri) || list.length >= 5) return;
      this.blocked.set(id, [...list, uri]);
    }
    this.emit();
  }

  registerFrame(id: string, frame: HTMLIFrameElement) {
    const set = this.frames.get(id) ?? new Set<HTMLIFrameElement>();
    set.add(frame);
    this.frames.set(id, set);
  }

  unregisterFrame(id: string, frame: HTMLIFrameElement) {
    this.frames.get(id)?.delete(frame);
  }

  /**
   * 请页面给自己截一张（视野里那一屏）。画板上显示着就截那一份；没显示（不在视野里，Excalidraw 没挂 iframe）
   * 就在屏幕外临时开一份同样大小的页面截完关掉。截不了回 null。
   */
  async snapshot(id: string, size?: { width: number; height: number }): Promise<{ dataURL: string; width: number; height: number } | null> {
    // 画板上那份要真的摆出来了才算（不在视野里时 Excalidraw 把它藏成 0×0，截出来只是一块底色）。
    const live = [...(this.frames.get(id) ?? [])].find((f) => {
      const r = f.getBoundingClientRect();
      return f.isConnected && r.width > 20 && r.height > 20 && !!f.contentWindow;
    });
    if (live?.contentWindow) return this.requestSnap(live.contentWindow);
    return size ? this.offscreenSnap(id, size) : null;
  }

  private async offscreenSnap(id: string, size: { width: number; height: number }) {
    if (!this.entry(id)?.html) await this.load(id, null);
    const entry = this.entry(id);
    if (!entry?.html) return null;
    const doc = buildDoc(entry.html, entry.data, await libUrls(libNames(entry.html)));
    const frame = document.createElement("iframe");
    frame.setAttribute("sandbox", "allow-scripts");
    frame.setAttribute("aria-hidden", "true");
    frame.tabIndex = -1;
    const w = Math.max(40, Math.round(size.width));
    const h = Math.max(40, Math.round(size.height));
    // 放在屏幕外、不透明度 0（页面里面照常布局、照常画）。
    frame.style.cssText = `position:fixed;left:-30000px;top:0;width:${w}px;height:${h}px;border:0;opacity:0;pointer-events:none`;
    // 只听它的「好了」和截图回答；它的报错不进卡片的报错条（这是一份临时的）。
    const ready = new Promise<boolean>((resolve) => {
      const timer = window.setTimeout(() => done(false), 5000);
      const on = (e: MessageEvent) => {
        if (e.source !== frame.contentWindow) return;
        const m = fromCard(e.data);
        if (m?.type === "ready") done(true);
        else if (m?.type === "snap") this.resolveSnap(m);
      };
      const done = (ok: boolean) => {
        window.clearTimeout(timer);
        resolve(ok);
      };
      window.addEventListener("message", on);
      this.offscreenListeners.set(frame, on);
    });
    frame.srcdoc = doc;
    document.body.appendChild(frame);
    try {
      if (!(await ready) || !frame.contentWindow) return null;
      // 等页面把图表之类画完（动画、字体）。
      await new Promise((r) => window.setTimeout(r, 700));
      return await this.requestSnap(frame.contentWindow);
    } finally {
      const on = this.offscreenListeners.get(frame);
      if (on) window.removeEventListener("message", on);
      this.offscreenListeners.delete(frame);
      frame.remove();
    }
  }

  private offscreenListeners = new Map<HTMLIFrameElement, (e: MessageEvent) => void>();

  private async requestSnap(win: Window, timeoutMs = 6000): Promise<{ dataURL: string; width: number; height: number } | null> {
    const lib = await snapLibUrl();
    if (!lib) return null;
    const key = `snap-${++this.snapSeq}`;
    return new Promise((resolve) => {
      const timer = window.setTimeout(() => {
        this.snapWaits.delete(key);
        resolve(null);
      }, timeoutMs);
      this.snapWaits.set(key, (m) => {
        window.clearTimeout(timer);
        this.snapWaits.delete(key);
        resolve(m.dataURL ? { dataURL: m.dataURL, width: m.width, height: m.height } : null);
      });
      win.postMessage({ __dock: 1, type: "snap", id: key, lib }, "*");
    });
  }

  resolveSnap(m: Extract<FromCard, { type: "snap" }>) {
    this.snapWaits.get(m.id)?.(m);
  }

  /** 交给 Agent 的那几句变没变（报错、拦下的资源、改了数据的卡片）。 */
  noticeKey(): string {
    const errs = [...this.errors].map(([k, e]) => `${k}:${e.version}:${e.line}:${e.message}`);
    const blocked = [...this.blocked].map(([k, u]) => `${k}:${u.join(",")}`);
    return JSON.stringify([errs, blocked, [...this.touched.keys()]]);
  }

  /** 交给 Agent 的几句（下一步的上下文）：报错、被拦下的资源、用户改了数据。 */
  contextLines(elementOf: (card: string) => { element: string; title: string } | null): string[] {
    const name = (card: string) => {
      const e = elementOf(card);
      return e ? `卡片 ${e.element}「${e.title}」` : null;
    };
    const lines: string[] = [];
    for (const [card, err] of this.errors) {
      const n = name(card);
      if (n) lines.push(`${n}运行出错（v${err.version}${err.line ? ` 第 ${err.line} 行` : ""}）：${err.message}`);
    }
    for (const [card, uris] of this.blocked) {
      const n = name(card);
      if (n) lines.push(`${n}要加载的资源被沙箱拦下：${uris.join("、")}（卡片只能从 ${CARD_CDNS} 取，别的站点不通；图片用内联 SVG 或 data: URL）`);
    }
    for (const card of this.touched.keys()) {
      const e = elementOf(card);
      if (e) lines.push(`用户在卡片 ${e.element}「${e.title}」里改了数据（canvas_read { card: "${e.element}" } 看）`);
    }
    return lines;
  }

  openFull(card: string, element: string) {
    this.full = { card, element };
    this.emit();
  }

  closeFull() {
    if (!this.full) return;
    this.full = null;
    this.emit();
  }
}

export const cards = new Cards();

export function useCards(): Cards {
  useSyncExternalStore(cards.subscribe, cards.getTick);
  return cards;
}

function onPageMessage(card: string, version: number, m: FromCard) {
  if (m.type === "snap") cards.resolveSnap(m);
  else if (m.type === "blocked") cards.setBlocked(card, m.uri);
  else if (m.type === "setData") cards.setData(card, m.data);
  else if (m.type === "send") cards.setOffer(card, m.text);
  else if (m.type === "error") cards.setError(card, { version, message: m.message, line: m.line, col: m.col });
}

// ---- 卡片 iframe ----

/** 模型写的页面：只开 allow-scripts（不同源），外层按 event.source 认消息。 */
function CardFrame({ card, entry, title }: { card: string; entry: Entry; title: string }) {
  const ref = useRef<HTMLIFrameElement>(null);
  const [doc, setDoc] = useState<string | null>(null);
  /** 页面手里那份数据：同一份就不再推回去（页面自己 setData 的）。 */
  const pageData = useRef<unknown>(undefined);
  const { html, version, data } = entry;

  useEffect(() => {
    let alive = true;
    void libUrls(libNames(html)).then((libs) => {
      if (!alive) return;
      pageData.current = cards.entry(card)?.data ?? null;
      setDoc(buildDoc(html, pageData.current, libs));
    });
    return () => {
      alive = false;
    };
  }, [card, html, version]);

  useEffect(() => {
    if (!doc || data === pageData.current) return;
    pageData.current = data;
    ref.current?.contentWindow?.postMessage({ __dock: 1, type: "data", data }, "*");
  }, [data, doc]);

  // 登记这扇页面：截图时要找它。
  useEffect(() => {
    const frame = ref.current;
    if (!frame) return;
    cards.registerFrame(card, frame);
    return () => cards.unregisterFrame(card, frame);
  }, [card, doc]);

  useEffect(() => {
    const on = (e: MessageEvent) => {
      if (!ref.current || e.source !== ref.current.contentWindow) return;
      const m = fromCard(e.data);
      if (!m) return;
      if (m.type === "setData") pageData.current = m.data;
      onPageMessage(card, version, m);
    };
    window.addEventListener("message", on);
    return () => window.removeEventListener("message", on);
  }, [card, version]);

  if (doc === null) return <div className="card-note">正在打开卡片…</div>;
  return <iframe ref={ref} className="card-frame" title={title} sandbox="allow-scripts" srcDoc={doc} referrerPolicy="no-referrer" />;
}

/** 画板上的卡片（Excalidraw 的 renderEmbeddable）。点一下选中，再点一下才进得去页面（Excalidraw 的规矩）。 */
export function BoardCard({ el }: { el: any }) {
  const c = useCards();
  const info = cardInfo(el);
  useEffect(() => {
    if (info) c.ensure(info);
  }, [c, info?.id, info?.v, info?.d]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!info) return null;
  const entry = c.entry(info.id);
  const title = entry?.meta.title || info.title || "卡片";
  const err = c.errors.get(info.id);
  const inFull = c.full?.card === info.id;
  return (
    <div className="card-box" data-el={el.id}>
      <div className="card-head">
        <span className="card-title">{title}</span>
        <span className="card-ver">v{entry?.version || info.v}</span>
        {entry?.preview != null && <span className="card-tag">旧版</span>}
        {err && <span className="card-dot" title="页面运行出错" />}
      </div>
      <div className="card-body">
        {inFull ? (
          <div className="card-note">正在铺满面板查看</div>
        ) : entry?.html ? (
          <CardFrame card={info.id} entry={entry} title={title} />
        ) : entry?.error ? (
          <div className="card-note is-error">{entry.error}</div>
        ) : (
          <div className="card-note">正在打开卡片…</div>
        )}
      </div>
    </div>
  );
}

// ---- 操作：版本、导出、报错条 ----

export interface CardActions {
  readOnly: boolean;
  /** 发给 Agent（用户点了才调）。 */
  send: (text: string) => void;
  rollback: (card: string, version: number) => Promise<void>;
  download: (name: string, text: string) => void;
  copy: (text: string) => void;
}

const clock = (ms: number) => {
  if (!ms) return "";
  const d = new Date(ms);
  const p = (n: number) => String(n).padStart(2, "0");
  return `${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
};

/** 菜单开着时点到别处就收起（鼠标没移出菜单也收）。 */
function useOutsideClose(open: boolean, close: () => void) {
  const ref = useRef<HTMLSpanElement>(null);
  useEffect(() => {
    if (!open) return;
    const on = (e: PointerEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) close();
    };
    window.addEventListener("pointerdown", on, true);
    return () => window.removeEventListener("pointerdown", on, true);
  }, [open, close]);
  return ref;
}

function VersionMenu({ card, entry, actions }: { card: string; entry: Entry; actions: CardActions }) {
  const [open, setOpen] = useState(false);
  const wrap = useOutsideClose(open, useCallback(() => setOpen(false), []));
  const list = [...(entry.meta.versions ?? [])].reverse();
  return (
    <span className="card-menu-wrap" ref={wrap}>
      <button className="card-btn" onClick={() => setOpen((o) => !o)} title="版本历史">
        v{entry.version}
        {entry.preview != null ? "（旧版）" : ""} ▾
      </button>
      {open && (
        <div className="card-menu" onMouseLeave={() => setOpen(false)}>
          {list.map((v) => (
            <button
              key={v.n}
              className={`card-menu-item ${v.n === entry.version ? "is-on" : ""}`}
              onClick={() => {
                setOpen(false);
                void cards.load(card, v.n === entry.latest ? null : v.n);
              }}
            >
              <span className="card-menu-n">v{v.n}</span>
              <span className="card-menu-note">{v.note || "—"}</span>
              <span className="card-menu-time">{clock(v.createdMs)}</span>
            </button>
          ))}
          {list.length === 0 && <div className="card-menu-empty">还没有版本</div>}
        </div>
      )}
      {entry.preview != null && !actions.readOnly && (
        <button
          className="card-btn is-strong"
          onClick={() => void actions.rollback(card, entry.preview!)}
          title={`把 v${entry.preview} 拷成新的最新版，历史不丢`}
        >
          回滚到 v{entry.preview}
        </button>
      )}
      {entry.preview != null && (
        <button className="card-btn" onClick={() => void cards.load(card, null)}>
          回到最新
        </button>
      )}
    </span>
  );
}

function ExportMenu({ entry, actions }: { entry: Entry; actions: CardActions }) {
  const [open, setOpen] = useState(false);
  const wrap = useOutsideClose(open, useCallback(() => setOpen(false), []));
  return (
    <span className="card-menu-wrap" ref={wrap}>
      <button className="card-btn" onClick={() => setOpen((o) => !o)} title="导出">
        ⬇
      </button>
      {open && (
        <div className="card-menu is-right" onMouseLeave={() => setOpen(false)}>
          <button
            className="card-menu-item"
            onClick={() => {
              setOpen(false);
              void selfContained(entry.html, entry.data).then((text) => actions.download(fileName(entry.meta.title), text));
            }}
          >
            下载 HTML（自包含，离线能开）
          </button>
          <button
            className="card-menu-item"
            onClick={() => {
              setOpen(false);
              actions.copy(entry.html);
            }}
          >
            复制源码
          </button>
        </div>
      )}
    </span>
  );
}

/** 报错条与「页面想发给 Agent」条：用户点了才发。 */
function Notices({ card, title, element, actions }: { card: string; title: string; element: string; actions: CardActions }) {
  const err = cards.errors.get(card);
  const offer = cards.offers.get(card);
  const blocked = cards.blocked.get(card);
  return (
    <>
      {blocked && (
        <div className="card-notice is-error">
          <span className="card-notice-text">
            页面要加载的资源被沙箱拦下：{blocked.join("、")}（卡片只能从 {CARD_CDNS} 取；Agent 下一步看得到）
          </span>
          <button className="card-btn" onClick={() => cards.setBlocked(card, null)}>
            知道了
          </button>
        </div>
      )}
      {err && (
        <div className="card-notice is-error">
          <span className="card-notice-text">
            运行出错{err.line ? `（v${err.version} 第 ${err.line} 行）` : `（v${err.version}）`}：{err.message}
          </span>
          <button
            className="card-btn is-strong"
            onClick={() => {
              actions.send(fixPrompt(title, element, err));
              cards.setError(card, null);
            }}
            title="把报错发给 Agent，让它修"
          >
            让 Agent 修复
          </button>
          <button className="card-btn" onClick={() => cards.setError(card, null)}>
            忽略
          </button>
        </div>
      )}
      {offer && (
        <div className="card-notice">
          <span className="card-notice-text">页面想发给 Agent：「{offer}」</span>
          <button
            className="card-btn is-strong"
            onClick={() => {
              actions.send(sendPrompt(title, element, offer));
              cards.setOffer(card, null);
            }}
          >
            发送
          </button>
          <button className="card-btn" onClick={() => cards.setOffer(card, null)}>
            不发
          </button>
        </div>
      )}
    </>
  );
}

/** 卡片下方的操作栏（选中时，或报错 / 页面想发话时）。`x` / `y` 是画布容器里的像素。 */
export function CardBar({ el, x, y, width, actions }: { el: any; x: number; y: number; width: number; actions: CardActions }) {
  const c = useCards();
  const info = cardInfo(el);
  if (!info) return null;
  const entry = c.entry(info.id);
  const title = entry?.meta.title || info.title || "卡片";
  return (
    <div className="card-bar" style={{ left: x, top: y, maxWidth: Math.max(320, width) }} onPointerDown={(e) => e.stopPropagation()}>
      <div className="card-bar-row">
        <span className="card-bar-title" title={title}>
          {title}
        </span>
        {entry && entry.meta.versions.length > 0 && <VersionMenu card={info.id} entry={entry} actions={actions} />}
        <button className="card-btn" onClick={() => c.openFull(info.id, el.id)} title="铺满面板查看（Esc 退出）">
          ⤢ 铺满
        </button>
        {entry?.html && <ExportMenu entry={entry} actions={actions} />}
      </div>
      <Notices card={info.id} title={title} element={el.id} actions={actions} />
    </div>
  );
}

/** 铺满面板查看：页面 / 源码 / 数据三页签，版本、导出、报错条都在。 */
export function CardFull({ actions }: { actions: CardActions }) {
  const c = useCards();
  const [tab, setTab] = useState<"page" | "source" | "data">("page");
  const full = c.full;
  const close = useCallback(() => cards.closeFull(), []);
  const box = useRef<HTMLDivElement>(null);
  // 打开时把焦点拿到外层：焦点还留在某张卡片的页面里时，Esc 只到那个 iframe，关不掉。
  useEffect(() => {
    if (full) box.current?.focus();
  }, [full?.card]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!full) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.stopPropagation();
        close();
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [full, close]);
  useEffect(() => setTab("page"), [full?.card]);
  if (!full) return null;
  const entry = c.entry(full.card);
  const title = entry?.meta.title || "卡片";
  const err = c.errors.get(full.card);
  const missing = entry ? unknownLibs(entry.html) : [];
  return (
    <div className="card-full" ref={box} tabIndex={-1} onPointerDown={(e) => e.stopPropagation()}>
      <div className="card-full-head">
        <span className="card-full-title" title={title}>
          {title}
        </span>
        {entry && entry.meta.versions.length > 0 && <VersionMenu card={full.card} entry={entry} actions={actions} />}
        <span className="card-seg">
          {(
            [
              ["page", "页面"],
              ["source", "源码"],
              ["data", "数据"],
            ] as const
          ).map(([k, label]) => (
            <button key={k} className={`card-seg-btn ${tab === k ? "is-on" : ""}`} onClick={() => setTab(k)}>
              {label}
            </button>
          ))}
        </span>
        <span className="card-full-gap" />
        {entry?.html && <ExportMenu entry={entry} actions={actions} />}
        <button className="card-btn" onClick={close} title="回到画板（Esc）">
          ✕
        </button>
      </div>
      {missing.length > 0 && (
        <div className="card-notice">没有内置这些库：{missing.map((n) => `dock:lib/${n}`).join("、")}。目前内置 chart.js；别的库请用 CDN 地址。</div>
      )}
      <div className="card-full-body">
        {!entry?.html ? (
          <div className="card-note">{entry?.error ?? "正在打开卡片…"}</div>
        ) : tab === "page" ? (
          <CardFrame card={full.card} entry={entry} title={title} />
        ) : tab === "source" ? (
          <Source html={entry.html} errorLine={err && err.version === entry.version ? err.line : null} />
        ) : (
          <pre className="card-code">{JSON.stringify(entry.data, null, 2) ?? "null"}</pre>
        )}
      </div>
      <Notices card={full.card} title={title} element={full.element} actions={actions} />
    </div>
  );
}

function Source({ html, errorLine }: { html: string; errorLine: number | null }) {
  const lines = html.split("\n");
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (errorLine) ref.current?.querySelector(".is-error")?.scrollIntoView({ block: "center" });
  }, [errorLine]);
  return (
    <div className="card-code" ref={ref}>
      {lines.map((l, i) => (
        <div key={i} className={`card-line ${errorLine === i + 1 ? "is-error" : ""}`}>
          <span className="card-ln">{i + 1}</span>
          <span className="card-lt">{l || " "}</span>
        </div>
      ))}
    </div>
  );
}

// ---- 截图 / 导出视频：卡片画成真实页面 ----

export interface CardShots {
  /** 交给 exportToCanvas / exportToBlob 的图片文件。 */
  files: Record<string, any>;
  /** 元素 id → 图片文件 id。 */
  byElement: Map<string, string>;
}

const HEAD_H = 26;

function loadImage(url: string): Promise<HTMLImageElement | null> {
  return new Promise((resolve) => {
    const img = new Image();
    img.onload = () => resolve(img);
    img.onerror = () => resolve(null);
    img.src = url;
  });
}

/** 一张卡片的样子：标题栏 + 页面截图（截不到就写明是什么卡片）。 */
async function composeCard(el: any, title: string, version: number, shot: { dataURL: string } | null): Promise<string> {
  const w = Math.max(40, Math.abs(el.width ?? 0));
  const h = Math.max(40, Math.abs(el.height ?? 0));
  const scale = Math.min(2, 2400 / Math.max(w, h));
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(w * scale);
  canvas.height = Math.round(h * scale);
  const ctx = canvas.getContext("2d")!;
  ctx.scale(scale, scale);
  ctx.fillStyle = "#ffffff";
  ctx.beginPath();
  ctx.roundRect(0, 0, w, h, 8);
  ctx.fill();
  ctx.save();
  ctx.clip();
  const img = shot ? await loadImage(shot.dataURL) : null;
  if (img) ctx.drawImage(img, 0, HEAD_H, w, h - HEAD_H);
  else {
    ctx.fillStyle = "#868e96";
    ctx.font = '500 16px -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif';
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText(`HTML 卡片「${title}」`, w / 2, HEAD_H + (h - HEAD_H) / 2 - 10);
    ctx.font = '13px -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif';
    ctx.fillText("（页面没截到）", w / 2, HEAD_H + (h - HEAD_H) / 2 + 14);
  }
  ctx.fillStyle = "#f8f9fa";
  ctx.fillRect(0, 0, w, HEAD_H);
  ctx.fillStyle = "#e9ecef";
  ctx.fillRect(0, HEAD_H - 1, w, 1);
  ctx.textAlign = "left";
  ctx.textBaseline = "middle";
  ctx.fillStyle = "#1c1c1e";
  ctx.font = '600 12px -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif';
  ctx.fillText(title, 10, HEAD_H / 2);
  const tw = ctx.measureText(title).width;
  ctx.fillStyle = "#868e96";
  ctx.font = '12px -apple-system, "PingFang SC", "Microsoft YaHei", sans-serif';
  ctx.fillText(`v${version}`, 16 + tw, HEAD_H / 2);
  ctx.restore();
  ctx.strokeStyle = "#ced4da";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.roundRect(0.5, 0.5, w - 1, h - 1, 8);
  ctx.stroke();
  return canvas.toDataURL("image/png");
}

let shotSeq = 0;

/** 这些元素里的卡片各截一张（并行），画成图片文件。 */
export async function cardShots(elements: readonly any[]): Promise<CardShots> {
  const out: CardShots = { files: {}, byElement: new Map() };
  const list = elements.filter((e) => !e.isDeleted && cardInfo(e));
  await Promise.all(
    list.map(async (el) => {
      const info = cardInfo(el)!;
      const entry = cards.entry(info.id);
      const title = entry?.meta.title || info.title || "卡片";
      const version = entry?.version || info.v;
      const shot = await cards.snapshot(info.id, { width: Math.abs(el.width ?? 0), height: Math.abs(el.height ?? 0) - HEAD_H });
      const dataURL = await composeCard(el, title, version, shot);
      const fileId = `dock-card-shot-${++shotSeq}`;
      out.files[fileId] = { id: fileId, mimeType: "image/png", dataURL, created: Date.now() };
      out.byElement.set(el.id, fileId);
    }),
  );
  return out;
}

/** 把卡片元素换成同位置、同大小、同透明度的图片元素（Excalidraw 导出时只会画个写着地址的框）。 */
export function swapCards<T extends Record<string, any>>(elements: readonly T[], shots: CardShots): T[] {
  if (shots.byElement.size === 0) return elements as T[];
  return elements.map((el) => {
    const fileId = shots.byElement.get(el.id);
    if (!fileId || !cardInfo(el)) return el;
    // 圆角、描边都画在图片里了：别让 Excalidraw 再裁一遍角。
    return { ...el, type: "image", fileId, status: "saved", scale: [1, 1], crop: null, link: null, roundness: null, strokeColor: "transparent", backgroundColor: "transparent" } as T;
  });
}

/** 画布 API 里卡片层要用的几样。 */
export interface CardApi {
  getSceneElements: () => readonly any[];
  getAppState: () => Record<string, any>;
  onChange: (cb: () => void) => () => void;
  /** 滚动、缩放（包括 scrollToContent 的动画）不一定走 onChange。 */
  onScrollChange?: (cb: () => void) => () => void;
}

const BAR_W = 340;

/** 画板上卡片的操作栏：跟着滚动 / 缩放走，优先放在卡片下边（上边有 Excalidraw 的旋转手柄）。 */
export function CardLayer({
  api,
  root,
  actions,
  hidden,
  onSelected,
}: {
  api: CardApi | null;
  /** 画布容器（操作栏的定位参照）：卡片画着时按它在页面上的实际位置摆栏。 */
  root: HTMLElement | null;
  actions: CardActions;
  hidden: boolean;
  onSelected: (on: boolean) => void;
}) {
  const c = useCards();
  const [, force] = useState(0);
  useEffect(() => {
    if (!api) return;
    let raf = 0;
    const tick = () => {
      if (raf) return;
      raf = requestAnimationFrame(() => {
        raf = 0;
        force((n) => n + 1);
      });
    };
    const off = api.onChange(tick);
    const offScroll = api.onScrollChange?.(tick);
    return () => {
      off();
      offScroll?.();
      if (raf) cancelAnimationFrame(raf);
    };
  }, [api]);
  const st = api?.getAppState() ?? {};
  const els = api ? api.getSceneElements().filter((e) => !e.isDeleted && cardInfo(e)) : [];
  const selected = Object.keys(st.selectedElementIds ?? {}).filter((k) => st.selectedElementIds[k]);
  const picked = selected.length === 1 ? els.find((e) => e.id === selected[0]) : undefined;
  useEffect(() => onSelected(!!picked), [!!picked]); // eslint-disable-line react-hooks/exhaustive-deps
  if (!api || hidden) return null;
  const zoom = st.zoom?.value ?? 1;
  const vw = st.width ?? 0;
  const vh = st.height ?? 0;
  const shown = els.filter((e) => {
    const id = cardInfo(e)!.id;
    return e === picked || c.errors.has(id) || c.offers.has(id) || c.blocked.has(id);
  });
  return (
    <>
      {shown.map((e) => {
        // 优先量卡片在页面上的实际位置（和画出来的一致）；没画出来时按场景坐标算。
        const box = root?.querySelector(`.card-box[data-el="${CSS.escape(e.id)}"]`)?.closest(".excalidraw__embeddable-container__inner");
        const rr = box?.getBoundingClientRect();
        const base = root?.getBoundingClientRect();
        const measured = rr && base && rr.width > 0 && rr.height > 0;
        const left = measured ? rr.left - base.left : (e.x + st.scrollX) * zoom;
        const top = measured ? rr.top - base.top : (e.y + st.scrollY) * zoom;
        const w = measured ? rr.width : e.width * zoom;
        const h = measured ? rr.height : e.height * zoom;
        if (left > vw || top > vh || left + w < 0 || top + h < 0) return null;
        const x = Math.max(8, Math.min(left, vw - BAR_W - 8));
        // 栏有多高：一行按钮，加上每条提示（报错 / 想发的话 / 拦下的资源）。
        const id = cardInfo(e)!.id;
        const notes = [c.errors.has(id), c.offers.has(id), c.blocked.has(id)].filter(Boolean).length;
        const barH = 44 + notes * 60;
        // 下边放得下放下边；不行放上边；都不行（卡片占满视野）就压在卡片自己的标题栏上，别挡页面内容。
        const below = top + h + 8;
        const above = top - barH - 4;
        const y = below + barH <= vh ? below : above >= 8 ? above : Math.max(8, top + 2);
        return <CardBar key={e.id} el={e} x={x} y={y} width={Math.min(w, BAR_W * 1.6)} actions={actions} />;
      })}
    </>
  );
}

export const CARD_CSS = `
.excalidraw__embeddable__outer { background: transparent; }
.card-box { position: relative; width: 100%; height: 100%; display: flex; flex-direction: column; overflow: hidden; border-radius: 8px;
  background: #fff; color: #1c1c1e; font: 12px/1.4 var(--font-sans, -apple-system, "PingFang SC", sans-serif); }
.card-head { flex-shrink: 0; display: flex; align-items: center; gap: 6px; height: 26px; padding: 0 10px; border-bottom: 1px solid #e9ecef; background: #f8f9fa; }
.card-title { font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card-ver { color: #868e96; font-variant-numeric: tabular-nums; }
.card-tag { padding: 0 6px; border-radius: 999px; background: #fff3bf; color: #e67700; font-size: 11px; }
.card-dot { width: 8px; height: 8px; border-radius: 50%; background: #e03131; flex-shrink: 0; }
.card-body { position: relative; flex: 1; min-height: 0; }
.card-frame { display: block; width: 100%; height: 100%; border: 0; background: #fff; }
.card-note { display: flex; align-items: center; justify-content: center; height: 100%; padding: 12px; color: #868e96; text-align: center; }
.card-note.is-error { color: #e03131; }
.card-bar { position: absolute; z-index: 25; display: flex; flex-direction: column; gap: 4px; padding: 5px 6px; border-radius: 10px;
  border: 1px solid rgba(0,0,0,0.1); background: rgba(255,255,255,0.96); color: #1c1c1e; box-shadow: 0 6px 20px rgba(0,0,0,0.12);
  font: 12px/1.4 var(--font-sans, -apple-system, "PingFang SC", sans-serif); backdrop-filter: blur(8px); }
.card-bar-row { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; }
.card-bar-title { max-width: 200px; padding: 0 4px; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card-btn { height: 24px; padding: 0 8px; border: 1px solid rgba(0,0,0,0.12); border-radius: 6px; background: #fff; color: #1c1c1e;
  font: 500 11.5px/22px var(--font-sans, sans-serif); cursor: pointer; white-space: nowrap; }
.card-btn:hover { background: #f1f3f5; }
.card-btn.is-strong { background: #1c1c1e; border-color: #1c1c1e; color: #fff; }
.card-btn.is-strong:hover { background: #3a3a3c; }
.card-menu-wrap { position: relative; display: inline-flex; gap: 4px; }
.card-menu { position: absolute; top: 28px; left: 0; z-index: 50; min-width: 260px; max-height: 300px; overflow-y: auto; padding: 4px;
  border-radius: 8px; border: 1px solid rgba(0,0,0,0.1); background: #fff; box-shadow: 0 8px 24px rgba(0,0,0,0.16); }
.card-menu.is-right { left: auto; right: 0; min-width: 200px; }
.card-menu-item { display: flex; align-items: baseline; gap: 8px; width: 100%; padding: 5px 8px; border: 0; border-radius: 6px; background: none;
  color: inherit; font: 12px/1.4 var(--font-sans, sans-serif); text-align: left; cursor: pointer; }
.card-menu-item:hover { background: #f1f3f5; }
.card-menu-item.is-on { background: #e7f5ff; }
.card-menu-n { font-weight: 600; font-variant-numeric: tabular-nums; }
.card-menu-note { flex: 1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card-menu-time { color: #868e96; font-size: 11px; font-variant-numeric: tabular-nums; }
.card-menu-empty { padding: 6px 8px; color: #868e96; }
.card-notice { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; padding: 5px 8px; border-radius: 8px; background: #e7f5ff; color: #1864ab; }
.card-notice.is-error { background: #fff5f5; color: #c92a2a; }
.card-notice-text { flex: 1; min-width: 120px; word-break: break-word; }
.card-full:focus { outline: none; }
.card-full { position: absolute; inset: 0; z-index: 40; display: flex; flex-direction: column; background: #fff; color: #1c1c1e;
  font: 12px/1.4 var(--font-sans, -apple-system, "PingFang SC", sans-serif); }
.card-full-head { flex-shrink: 0; display: flex; align-items: center; gap: 6px; height: 40px; padding: 0 10px; border-bottom: 1px solid #e9ecef; background: #f8f9fa; }
.card-full-title { max-width: 40%; font-weight: 600; font-size: 13px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.card-full-gap { flex: 1; }
.card-full-body { position: relative; flex: 1; min-height: 0; }
.card-full > .card-notice { margin: 6px 10px; }
.card-seg { display: inline-flex; padding: 2px; border-radius: 7px; background: #e9ecef; }
.card-seg-btn { height: 22px; padding: 0 10px; border: 0; border-radius: 5px; background: none; color: #495057; font: 500 11.5px/22px var(--font-sans, sans-serif); cursor: pointer; }
.card-seg-btn.is-on { background: #fff; color: #1c1c1e; box-shadow: 0 1px 2px rgba(0,0,0,0.08); }
.card-code { height: 100%; margin: 0; overflow: auto; padding: 8px 0; background: #fbfbfc; font: 12px/1.55 ui-monospace, SFMono-Regular, Menlo, monospace; white-space: pre; }
pre.card-code { padding: 10px 14px; }
.card-line { display: flex; }
.card-line.is-error { background: #ffe3e3; }
.card-ln { flex-shrink: 0; width: 44px; padding-right: 10px; text-align: right; color: #adb5bd; user-select: none; }
.card-lt { white-space: pre; }
/* 选中的是卡片：Excalidraw 的属性面板（描边、背景…）对网页没用，还会盖住卡片；链接浮层是内部的 dock-card:// 地址。 */
[data-card-selected] .excalidraw-hyperlinkContainer, [data-card-selected] .App-menu__left { display: none !important; }
[data-theme="dark"] .card-head, [data-theme="dark"] .card-full-head { background: #232327; border-color: #34343a; color: #f2f2f7; }
[data-theme="dark"] .card-box, [data-theme="dark"] .card-full { background: #1c1c1f; color: #f2f2f7; }
[data-theme="dark"] .card-bar, [data-theme="dark"] .card-menu { border-color: rgba(255,255,255,0.14); background: rgba(34,34,38,0.96); color: #f2f2f7; }
[data-theme="dark"] .card-btn { border-color: rgba(255,255,255,0.16); background: #2c2c32; color: #f2f2f7; }
[data-theme="dark"] .card-btn:hover, [data-theme="dark"] .card-menu-item:hover { background: #383840; }
[data-theme="dark"] .card-btn.is-strong { background: #f2f2f7; border-color: #f2f2f7; color: #1c1c1e; }
[data-theme="dark"] .card-seg { background: #2c2c32; }
[data-theme="dark"] .card-seg-btn { color: #a1a1aa; }
[data-theme="dark"] .card-seg-btn.is-on { background: #3a3a40; color: #fff; }
[data-theme="dark"] .card-code { background: #161618; color: #e9ecef; }
[data-theme="dark"] .card-line.is-error { background: rgba(224,49,49,0.25); }
[data-theme="dark"] .card-notice { background: rgba(77,171,247,0.16); color: #a5d8ff; }
[data-theme="dark"] .card-notice.is-error { background: rgba(224,49,49,0.18); color: #ffc9c9; }
`;
