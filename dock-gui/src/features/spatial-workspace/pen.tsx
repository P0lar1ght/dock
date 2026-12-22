// 画板的「构建者」：一支（或几支）全局的笔。画布上新出现的线条、图形、字都由笔画出来——
// 笔飞到那里，到了才开始画，笔尖跟着正在画的那一笔走；画完停一下，闲久了淡出。
//
// - penbus：要画 / 要写的地方登记一个 Job（笔尖该在哪、属于哪个节点）；
// - PenLayer：画布上一层，每帧给 Job 派笔（同一个 `data-pen-group` 共用一支、按登记顺序一个个来；
//   好几处同时要画就来好几支，最多 MAX_PENS，满了排队），笔到了把 Job 标成 `active`；
// - useDraw：SVG 里的手绘线一笔笔描出来（按 path 顺序，虚线照样虚），笔尖跟着描的位置；
// - 写字的 PenText 在 handwrite.tsx，也走这里。
//
// 什么时候画（`shouldDraw`）：第一次见到的 key 都画——打开画布时整块画板由笔建起来，之后新出现的
// （新节点、新连线、气泡换了形状、小人换了样子）也画；缩放换档重新挂上的（同一个 key 见过）直接显示。
// 兜底：笔 WAIT_MS 内没到就自己画；没挂 PenLayer、不在视野里 / 在 1D 视图里，不等笔。减少动效时都不画。

import { useEffect, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { ex } from "./theme";

/** 最多同时几支笔。 */
const MAX_PENS = 10;
/** 画完 / 写完笔停多久再走。 */
export const LINGER_MS = 400;
/** 闲下来的笔多久后收起（淡出）。 */
const PARK_MS = 1200;
/** 等笔最多等多久，过了自己画。 */
export const WAIT_MS = 2500;
/** 笔尖离目标多近算「到了」（像素）。 */
const ARRIVE_PX = 10;
/** 没挂 PenLayer 时（不在画布上）不等笔，稍等一下就自己画。 */
const NO_LAYER_MS = 200;
/** 描线速度（屏幕像素 / 毫秒）和一笔的时长范围。 */
const DRAW_SPEED = 1.1;
const DRAW_MIN_MS = 260;
const DRAW_MAX_MS = 1100;

export const reducedMotion = () => typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;

// ---- penbus ----

export type Job = {
  /** 笔尖该在的位置（视口坐标）；量不到返回 null。 */
  point: () => { x: number; y: number } | null;
  /** 用来找所属节点（`data-pen-group`）、判断在不在 1D 视图里。 */
  el: () => Element | null;
  /** 画完 / 写完了：笔可以去下一个。 */
  done: boolean;
  /** 笔到了（或不用等笔）：可以往下画。 */
  active: boolean;
  /** 开始等笔的时刻。 */
  since: number;
};
const jobs = new Map<number, Job>();
let nextJob = 1;
/** 挂着几层 PenLayer：没有就不等笔。 */
let layers = 0;
const wake = new Set<() => void>();
const ping = () => wake.forEach((fn) => fn());

/** 登记一个要画 / 要写的地方，回它的 id。 */
export function addJob(job: Omit<Job, "done" | "active" | "since">): number {
  const id = nextJob++;
  jobs.set(id, { ...job, done: false, active: false, since: performance.now() });
  ping();
  return id;
}
export const getJob = (id: number) => jobs.get(id);
export function finishJob(id: number) {
  const j = jobs.get(id);
  if (j) j.done = true;
  ping();
}
export function dropJob(id: number) {
  if (jobs.delete(id)) ping();
}
/**
 * 这一帧能不能往下画：笔到了，或者等太久了；没挂 PenLayer 的稍等就画。
 * （画布刚挂上时节点比 PenLayer 先登记，所以「有没有笔层」在画的时候才看。）
 */
export const mayDraw = (id: number, now: number) => {
  const j = jobs.get(id);
  return !j || j.active || now - j.since >= WAIT_MS || (layers === 0 && now - j.since >= NO_LAYER_MS);
};

/** 见过的 key → 第一次见到的时刻。 */
const seen = new Map<string, number>();
/**
 * 第一次见到之后这么久以内再问，仍算第一次：开发模式的 StrictMode 会把刚挂上的组件
 * 立刻卸下再挂一遍（effect / state 初始化都跑两遍），第二遍不能当成「见过」。缩放换档的重新挂上远晚于这个窗口。
 */
const SAME_MOUNT_MS = 150;
/** 忘掉一个 key：下次出现时再画一遍（应用卡折叠 / 展开切回来时）。 */
export const forgetDraw = (key: string) => void seen.delete(key);
/** 这个 key 第一次出现：要用笔画。见过的（缩放换档重新挂上）不再画。 */
export function shouldDraw(key: string): boolean {
  const now = performance.now();
  const at = seen.get(key);
  if (at !== undefined && now - at > SAME_MOUNT_MS) return false;
  if (at === undefined) seen.set(key, now);
  return !reducedMotion();
}

// ---- 描线 ----

/** 虚线的 dasharray 只画到 `d`：按原来的花样排到 d，后面一整段空。 */
function partialDash(pattern: number[], d: number, len: number): string {
  const out: number[] = [];
  let at = 0;
  let i = 0;
  while (at < d) {
    const seg = Math.min(pattern[i % pattern.length], d - at);
    out.push(seg);
    at += seg;
    i++;
  }
  if (out.length % 2 === 1) out.push(len + 1);
  else out[out.length - 1] += len + 1;
  return out.join(" ");
}

/**
 * 把 `ref` 里的手绘线一笔笔描出来（`key` 第一次见到、画布铺开之后才描）。按 path 的顺序：
 * 前面的画完、当前这笔画到一半、后面的先藏着；文字和实心填充等线描完再出来。笔尖跟着描的位置。
 */
export function useDraw(ref: RefObject<SVGElement | null>, key: string | null | undefined) {
  useLayoutEffect(() => {
    const root = ref.current;
    if (!root || !key || !shouldDraw(key)) return;
    const paths = [...root.querySelectorAll<SVGPathElement>("path")];
    if (!paths.length) return;
    const solids = paths.filter((p) => (p.getAttribute("stroke") ?? "none") === "none");
    const strokes = paths.filter((p) => !solids.includes(p));
    const texts = [...root.querySelectorAll<SVGTextElement>("text")];
    const lens = strokes.map((p) => p.getTotalLength());
    const dashes = strokes.map((p) => {
      const raw = p.getAttribute("stroke-dasharray");
      return raw ? raw.split(/[\s,]+/).map(Number).filter((n) => n > 0) : null;
    });
    const total = lens.reduce((a, b) => a + b, 0);
    if (total <= 0) return;
    // 屏幕上的长度定时长（缩远了画得快）。
    const scale = (() => {
      const m = strokes[0]?.getScreenCTM();
      return m ? Math.hypot(m.a, m.b) : 1;
    })();
    const ms = Math.min(DRAW_MAX_MS, Math.max(DRAW_MIN_MS, (total * scale) / DRAW_SPEED));
    const paint = (s: number) => {
      let left = s;
      strokes.forEach((p, i) => {
        const len = lens[i];
        const d = Math.max(0, Math.min(len, left));
        left -= len;
        const pattern = dashes[i];
        if (pattern) {
          p.style.strokeDasharray = d >= len ? "" : d <= 0 ? `0 ${len + 1}` : partialDash(pattern, d, len);
          p.style.strokeDashoffset = "";
        } else {
          p.style.strokeDasharray = `${len + 1} ${len + 1}`;
          p.style.strokeDashoffset = `${len + 1 - d}`;
        }
      });
    };
    // 外框（RoughShape）画完之前，框的底色和框里的东西（按钮、字）先藏着（spatial.css 的 sw-drawing）。
    const frame = root instanceof SVGSVGElement && root.parentElement && !(root.parentElement instanceof SVGElement) ? root.parentElement : null;
    const hide = (v: boolean) => {
      for (const t of [...texts, ...solids]) (t as SVGElement).style.opacity = v ? "0" : "";
      frame?.classList.toggle("sw-drawing", v);
    };
    let tip: { x: number; y: number } | null = null;
    const tipAt = (s: number) => {
      let left = s;
      for (let i = 0; i < strokes.length; i++) {
        if (left <= lens[i] || i === strokes.length - 1) {
          const p = strokes[i];
          const pt = p.getPointAtLength(Math.max(0, Math.min(lens[i], left)));
          const m = p.getScreenCTM();
          if (!m) return null;
          return { x: m.a * pt.x + m.c * pt.y + m.e, y: m.b * pt.x + m.d * pt.y + m.f };
        }
        left -= lens[i];
      }
      return null;
    };
    paint(0);
    hide(true);
    tip = tipAt(0);
    const id = addJob({ point: () => tip, el: () => root });
    let s = 0;
    let last = performance.now();
    let raf = 0;
    let linger = 0;
    const restore = () => {
      for (const p of strokes) {
        p.style.strokeDasharray = "";
        p.style.strokeDashoffset = "";
      }
      hide(false);
    };
    const tick = (now: number) => {
      // 画到一半被摘下来（没走卸载清理）：线条恢复成完整的再撤任务。
      if (!root.isConnected) {
        restore();
        return dropJob(id);
      }
      if (!mayDraw(id, now)) {
        last = now;
        raf = requestAnimationFrame(tick);
        return;
      }
      s = Math.min(total, s + ((now - last) / ms) * total);
      last = now;
      paint(s);
      tip = tipAt(s);
      if (s < total) raf = requestAnimationFrame(tick);
      else {
        restore();
        finishJob(id);
        linger = window.setTimeout(() => dropJob(id), LINGER_MS);
      }
    };
    raf = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(linger);
      restore();
      dropJob(id);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
}

// ---- 画布上的笔 ----

type Pen = { x: number; y: number; shown: boolean; group: string | null; freeAt: number };

/** 一支手绘铅笔（笔尖在左下角 3,29）。 */
function PencilIcon() {
  return (
    <svg width={32} height={32} viewBox="0 0 32 32" aria-hidden>
      <path d="M3 29 L6 21 L23 4 Q25 2 27 4 L28 5 Q30 7 28 9 L11 26 Z" fill={ex("#ffe066")} stroke={ex("#1e1e1e")} strokeWidth={1.6} strokeLinejoin="round" />
      <path d="M6 21 L11 26" stroke={ex("#1e1e1e")} strokeWidth={1.4} strokeLinecap="round" />
      <path d="M20.5 6.5 L25.5 11.5" stroke={ex("#1e1e1e")} strokeWidth={1.4} strokeLinecap="round" />
      <path d="M3 29 L4.4 25.2 L6.8 27.6 Z" fill={ex("#1e1e1e")} />
    </svg>
  );
}

/**
 * 画布上的笔（挂在画布容器里，铺满、不接指针）。没活时不跑循环。
 * 每帧：按组找每组排在最前、还没做完的 Job；给没笔的组派一支（闲着的先上，不够新来一支，满了排队）；
 * 笔往笔尖目标平滑地飞，到了把那个 Job 标成能画。看不见的 Job 不派笔、直接放行。
 */
export function PenLayer() {
  const box = useRef<HTMLDivElement>(null);
  const els = useRef<(HTMLDivElement | null)[]>([]);
  const pens = useRef<Pen[]>([]);
  const [count, setCount] = useState(0);

  useEffect(() => {
    if (reducedMotion()) return;
    layers++;
    let raf = 0;
    const frame = () => {
      raf = 0;
      const host = box.current;
      if (!host) return;
      const area = host.getBoundingClientRect();
      const now = performance.now();
      const list = pens.current;

      // 每组排在最前、还没做完的 Job（登记顺序 = 出现顺序）。看不见的直接放行。
      const heads = new Map<string, { id: number; x: number; y: number }>();
      for (const [id, j] of jobs) {
        if (j.done) continue;
        const el = j.el();
        const pt = j.point();
        if (!el || !el.isConnected || !pt) continue;
        const hidden = el.closest(".sw-focus") || pt.x < area.left || pt.x > area.right || pt.y < area.top || pt.y > area.bottom;
        if (hidden) {
          j.active = true;
          continue;
        }
        const group = el.closest("[data-pen-group]")?.getAttribute("data-pen-group") ?? `j${id}`;
        if (!heads.has(group)) heads.set(group, { id, x: pt.x - area.left, y: pt.y - area.top });
      }

      // 组里没活了的笔放回去；有活没笔的组派一支。
      for (const p of list) if (p.group && !heads.has(p.group)) Object.assign(p, { group: null, freeAt: now });
      const served = new Set(list.map((p) => p.group));
      for (const [group, head] of heads) {
        if (served.has(group)) continue;
        let p = list.find((q) => !q.group);
        if (!p && list.length < MAX_PENS) {
          p = { x: head.x, y: head.y, shown: false, group: null, freeAt: now };
          list.push(p);
          setCount(list.length);
        }
        if (!p) break;
        p.group = group;
        served.add(group);
      }

      let busy = false;
      list.forEach((p, i) => {
        const head = p.group ? heads.get(p.group) : undefined;
        let writing = false;
        if (head) {
          const j = jobs.get(head.id);
          // 刚出来的笔直接到位；还没到的往目标飞（每帧走剩下的 30%）；到了就贴着笔尖走。
          if (!p.shown) Object.assign(p, { x: head.x, y: head.y });
          else if (j?.active) Object.assign(p, { x: p.x + (head.x - p.x) * 0.6, y: p.y + (head.y - p.y) * 0.6 });
          else Object.assign(p, { x: p.x + (head.x - p.x) * 0.3, y: p.y + (head.y - p.y) * 0.3 });
          p.shown = true;
          p.freeAt = now;
          if (j && !j.active && Math.hypot(head.x - p.x, head.y - p.y) < ARRIVE_PX) j.active = true;
          writing = !!j?.active;
          busy = true;
        } else if (p.shown && now - p.freeAt > PARK_MS) p.shown = false;
        else if (p.shown) busy = true;
        const el = els.current[i];
        if (el) {
          el.style.transform = `translate(${p.x - 3}px, ${p.y - 29}px)`;
          el.style.opacity = p.shown ? "1" : "0";
          el.classList.toggle("sw-pen-writing", writing);
        }
      });
      if (busy || jobs.size) raf = requestAnimationFrame(frame);
    };
    const kick = () => {
      if (!raf) raf = requestAnimationFrame(frame);
    };
    wake.add(kick);
    kick();
    return () => {
      layers--;
      wake.delete(kick);
      if (raf) cancelAnimationFrame(raf);
    };
  }, []);

  return (
    <div ref={box} aria-hidden className="sw-pens pointer-events-none absolute inset-0 z-[15] overflow-hidden transition-opacity duration-200">
      {Array.from({ length: count }, (_, i) => (
        <div key={i} ref={(el) => void (els.current[i] = el)} className="sw-pen absolute left-0 top-0 opacity-0 transition-opacity duration-300" style={{ willChange: "transform" }}>
          <div className="sw-pen-tip">
            <PencilIcon />
          </div>
        </div>
      ))}
    </div>
  );
}
