// 正文和思考：新字先淡后实（不改 DOM，用 CSS Custom Highlight 盖颜色；不支持的浏览器照原样）；
// 思考在小人够地方时写在云朵里，正文列只留一行「正在思考」。

import { useEffect, useLayoutEffect, useRef, type ReactNode, type RefObject } from "react";
import type { TurnItem } from "dock-core";
import { Reasoning } from "../../../components/Reasoning";
import { reducedMotion } from "../pen";
import { useStage } from "./context";
import { cloudWidth } from "./place";

/** 一段新字从淡到实用多久，分几档（one-d.css 的 ::highlight(od-fresh-N)）。 */
const FADE_MS = 420;
const LEVELS = 4;

function useAnchor(id: string): RefObject<HTMLDivElement | null> {
  const { director } = useStage();
  const ref = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => director.addAnchor(id, ref.current!), [director, id]);
  return ref;
}

/** 从末尾往前找：文字偏移 → 文字节点里的位置（只走用得到的那几个节点）。 */
function rangesFrom(root: HTMLElement, spans: { start: number; end: number }[], total: number): (Range | null)[] {
  const out: (Range | null)[] = spans.map(() => null);
  const min = Math.min(...spans.map((s) => s.start));
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  const nodes: { node: Text; from: number }[] = [];
  let at = total;
  // 只看文字节点：元素算「跳过」，lastChild 会一直钻到最后那个文字节点。
  let node = walker.lastChild() as Text | null;
  while (node && at > min) {
    at -= node.data.length;
    nodes.push({ node, from: at });
    node = walker.previousNode() as Text | null;
  }
  spans.forEach((s, i) => {
    const a = nodes.find((n) => n.from <= s.start);
    const b = nodes.find((n) => n.from < s.end);
    if (!a || !b) return;
    const r = document.createRange();
    r.setStart(a.node, Math.min(a.node.data.length, s.start - a.from));
    r.setEnd(b.node, Math.min(b.node.data.length, s.end - b.from));
    out[i] = r;
  });
  return out;
}

function useSoftText(ref: RefObject<HTMLElement | null>, text: string, live: boolean) {
  const pieces = useRef<{ start: number; end: number; at: number }[]>([]);
  const seen = useRef(-1);
  const raf = useRef(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el || !live || reducedMotion() || typeof CSS === "undefined" || !CSS.highlights) return;
    const total = el.textContent?.length ?? 0;
    // 刚挂上时已经有的字不算新的（切回来看、翻历史）。
    if (seen.current < 0) seen.current = total > 40 ? total : 0;
    if (total > seen.current) pieces.current.push({ start: seen.current, end: total, at: performance.now() });
    seen.current = total;
    const paint = () => {
      raf.current = 0;
      const now = performance.now();
      const root = ref.current;
      const length = root?.textContent?.length ?? 0;
      pieces.current = pieces.current.filter((p) => now - p.at < FADE_MS && p.start < length);
      const ranges = root && pieces.current.length ? rangesFrom(root, pieces.current.map((p) => ({ start: p.start, end: Math.min(p.end, length) })), length) : [];
      const levels: Range[][] = Array.from({ length: LEVELS }, () => []);
      ranges.forEach((r, i) => r && levels[Math.min(LEVELS - 1, Math.floor(((now - pieces.current[i].at) / FADE_MS) * LEVELS))].push(r));
      levels.forEach((list, i) => (list.length ? CSS.highlights.set(`od-fresh-${i}`, new Highlight(...list)) : CSS.highlights.delete(`od-fresh-${i}`)));
      if (pieces.current.length) raf.current = requestAnimationFrame(paint);
    };
    // 当场盖上：等到下一帧就已经实打实画过一次了，会闪。
    cancelAnimationFrame(raf.current);
    paint();
  }, [ref, text, live]);
  useEffect(
    () => () => {
      if (!raf.current) return;
      cancelAnimationFrame(raf.current);
      raf.current = 0;
      for (let i = 0; i < LEVELS; i++) CSS.highlights?.delete(`od-fresh-${i}`);
    },
    [],
  );
}

export function StageText({ item, live, children }: { item: Extract<TurnItem, { kind: "text" }>; live: boolean; children: ReactNode }) {
  const { director } = useStage();
  const ref = useAnchor(item.id);
  // 开始说话了：上一张卡不用再占着「最新」。
  useEffect(() => {
    if (live) director.setLatest(null);
  }, [director, live]);
  useSoftText(ref, item.text, live);
  return <div ref={ref}>{children}</div>;
}

export function StageReasoning({ item }: { item: Extract<TurnItem, { kind: "reasoning" }> }) {
  const { director, layout } = useStage();
  const ref = useAnchor(item.id);
  const live = item.endedAt === null;
  useEffect(() => {
    if (live) director.setLatest(null);
  }, [director, live]);
  return (
    <div ref={ref}>
      <Reasoning item={item} peek={cloudWidth(layout) === 0} />
    </div>
  );
}
