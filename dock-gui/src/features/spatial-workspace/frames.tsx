// 给画布里的输入框（经典界面共用的 Composer）套一圈手绘边：找到 `[data-composer]`，
// 量它的大小，把 roughjs 画的外框直接挂进它里面（portal）。输入框本身不改，换会话重挂了也跟得上。

import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { RoughShape, seedOf } from "./rough";
import { ex } from "./theme";

function useComposers(root: HTMLElement | null): HTMLElement[] {
  const [els, setEls] = useState<HTMLElement[]>([]);
  useEffect(() => {
    if (!root) return;
    const scan = () => {
      const next = [...root.querySelectorAll<HTMLElement>("[data-composer]")];
      setEls((prev) => (prev.length === next.length && prev.every((e, i) => e === next[i]) ? prev : next));
    };
    scan();
    const mo = new MutationObserver(scan);
    mo.observe(root, { childList: true, subtree: true });
    return () => mo.disconnect();
  }, [root]);
  return els;
}

function Frame({ el, index }: { el: HTMLElement; index: number }) {
  const [size, setSize] = useState({ w: 0, h: 0 });
  useEffect(() => {
    const ro = new ResizeObserver(() => setSize({ w: Math.round(el.offsetWidth), h: Math.round(el.offsetHeight) }));
    ro.observe(el);
    return () => ro.disconnect();
  }, [el]);
  if (!size.w || !size.h) return null;
  return createPortal(
    <RoughShape width={size.w} height={size.h} seed={seedOf(`composer/${index}`)} stroke={ex("#1e1e1e")} strokeWidth={1.3} radius={12} roughness={0.9} />,
    el,
  );
}

/** `root` 里每个输入框一圈手绘边。 */
export function ComposerFrames({ root }: { root: HTMLElement | null }) {
  const els = useComposers(root);
  return (
    <>
      {els.map((el, i) => (
        <Frame key={i} el={el} index={i} />
      ))}
    </>
  );
}
