// 用笔写出来的字（笔和调度在 pen.tsx）：字尾放一个看不见的锚点，要写的时候登记一个 Job；
// 笔到了才往下写（没写的字先攒着，到了再追），笔跟着字尾走。
// - 字变了只重写变了的那截：往后长（流式输出）只写新多出来的；换了一句从头写；只改了结尾（第 2 → 3 步）只写结尾；
// - 积压太多就加快，最多 MAX_MS 追平，不落后于模型；
// - 挂上时：给了 `drawKey` 的第一次见到就写一遍（打开画布时整片写出来），缩放换档重新挂上的（key 见过）直接显示；
//   `writeOnMount` 的每次挂上都写；都没给的直接显示；
// - 字尾被截掉（line-clamp / truncate 藏起来的那几行）时，笔停在看得见的那一截末尾，不跑出框。
// 同一个节点（`data-pen-group`）里先画框、再写字，共用一支笔。减少动效时直接显示。

import { memo, useEffect, useRef, useState } from "react";
import { addJob, dropJob, finishJob, getJob, LINGER_MS, mayDraw, reducedMotion, shouldDraw } from "./pen";

/** 最近的一个会裁切内容的祖先（line-clamp / truncate 都是 overflow: hidden）：最多往上找几层。 */
function clipOf(el: HTMLElement): HTMLElement | null {
  let at = el.parentElement;
  for (let i = 0; at && i < 4; i++, at = at.parentElement) {
    if (getComputedStyle(at).overflow !== "visible") return at;
  }
  return null;
}

/** 笔尖该在的位置：字尾；字尾被裁掉了就停在裁切框里看得见的那一截末尾。 */
function tipOf(anchor: HTMLElement): { x: number; y: number } {
  const r = anchor.getBoundingClientRect();
  const y = r.top + r.height * 0.85;
  const clip = clipOf(anchor);
  if (!clip) return { x: r.left, y };
  const c = clip.getBoundingClientRect();
  const lineH = parseFloat(getComputedStyle(clip).lineHeight) || r.height || 16;
  // 被裁掉的那几行在框下面：停到最后一行的末尾（省略号那里）。
  if (r.top >= c.bottom - 1) return { x: c.right - 4, y: c.bottom - lineH * 0.15 };
  return { x: Math.min(Math.max(r.left, c.left), c.right - 4), y: Math.min(y, c.bottom - 2) };
}

/** 每个字写多久（毫秒）。 */
const PER_CHAR = 55;
/** 一次积压最多用多久写完。 */
const MAX_MS = 1200;

/** 现在露出几个字。`pen` = 字尾要放锚点（在写或刚写完）。 */
function usePen(text: string, writeOnMount: boolean, drawKey: string | undefined, anchor: { current: HTMLSpanElement | null }): { shown: number; pen: boolean } {
  const total = [...text].length;
  const [shown, setShown] = useState(() => ((writeOnMount || (drawKey && shouldDraw(drawKey))) && !reducedMotion() ? 0 : total));
  const [pen, setPen] = useState(false);
  const prev = useRef(text);
  const shownRef = useRef(shown);
  shownRef.current = shown;
  const id = useRef(0);

  const release = () => {
    if (!id.current) return;
    dropJob(id.current);
    id.current = 0;
  };
  // 卸下时把登记撤掉。
  useEffect(() => release, []);

  useEffect(() => {
    const n = [...text].length;
    const was = prev.current;
    prev.current = text;
    if (reducedMotion()) {
      setShown(n);
      return;
    }
    // 和原来相同的开头留着，从不同的地方起接着写（流式往后长 = 整段相同；换了一句 = 从头写）。
    const a = [...was];
    const b = [...text];
    let same = 0;
    while (same < a.length && same < b.length && a[same] === b[same]) same++;
    let from = Math.min(shownRef.current, same);
    if (from >= n) {
      // 新的字已经全露着（比如删短了）：不用写，上一段留下的任务也撤掉（不然笔层一直空转）。
      setShown(n);
      setPen(false);
      release();
      return;
    }
    setShown(from);
    setPen(true);
    // 登记（流式接着写时沿用同一份，笔不用走）。
    if (!id.current || !getJob(id.current)) {
      id.current = addJob({
        el: () => anchor.current,
        point: () => (anchor.current ? tipOf(anchor.current) : null),
      });
    } else getJob(id.current)!.done = false;
    let last = performance.now();
    let acc = 0;
    let raf = 0;
    let linger = 0;
    const tick = (now: number) => {
      // 笔还没到：先等（字攒着），等太久就自己写。
      if (!mayDraw(id.current, now)) {
        last = now;
        raf = requestAnimationFrame(tick);
        return;
      }
      // 剩下的字按剩余量定速度：攒多了写快点。
      const per = Math.min(PER_CHAR, MAX_MS / Math.max(1, n - from));
      acc += now - last;
      last = now;
      const step = Math.floor(acc / per);
      if (step > 0) {
        acc -= step * per;
        from = Math.min(n, from + step);
        setShown(from);
      }
      if (from < n) raf = requestAnimationFrame(tick);
      else {
        finishJob(id.current);
        linger = window.setTimeout(() => {
          setPen(false);
          release();
        }, LINGER_MS);
      }
    };
    raf = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(raf);
      window.clearTimeout(linger);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [text]);

  return { shown: Math.min(shown, total), pen };
}

/**
 * 一段用笔写出来的字（行内）。外面的截断（line-clamp / truncate）照常生效。
 * 同一个 `data-pen-group` 里的几段共用一支笔。
 */
export const PenText = memo(function PenText({
  text,
  className = "",
  color,
  writeOnMount = false,
  drawKey,
}: {
  text: string;
  className?: string;
  color?: string;
  writeOnMount?: boolean;
  /** 第一次见到就写一遍（打开画布时整片写出来）；缩放换档重新挂上的不重写。 */
  drawKey?: string;
}) {
  const anchor = useRef<HTMLSpanElement>(null);
  const { shown, pen } = usePen(text, writeOnMount, drawKey, anchor);
  const visible = shown >= [...text].length ? text : [...text].slice(0, shown).join("");
  return (
    <span className={className} style={color ? { color } : undefined}>
      {visible}
      {pen && <span ref={anchor} aria-hidden className="relative inline-block w-0 align-baseline" />}
    </span>
  );
});

/** 气泡里的动词（回复、思考、请求批准……）：出场就写一遍，换了词重写。 */
export const HandWrite = memo(function HandWrite({ text, color, className = "", drawKey }: { text: string; color?: string; className?: string; drawKey?: string }) {
  return <PenText text={text} color={color} className={`sw-hand whitespace-nowrap ${className}`} writeOnMount={!drawKey} drawKey={drawKey} />;
});
