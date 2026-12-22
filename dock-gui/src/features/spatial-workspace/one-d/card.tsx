// 右边的一张卡：里面写什么由用的人给，外框、位置、箭头由 Director 每帧画（见 director.ts）。
// 放不下右边那一列（窄窗、并排画布）时排在动作行下面，框就地画。

import { useLayoutEffect, useRef, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { seedOf } from "../rough";
import type { Spot } from "./director";
import { SketchBox, useSize } from "./sketch";
import { useStage } from "./context";

export interface CardProps {
  id: string;
  /** 对着对话流里的哪儿。 */
  spot: () => Spot | null;
  /** 刚发生的：箭头伸过来、框画出来；历史里的直接在那儿。 */
  fresh: boolean;
  tone: string;
  live?: boolean;
  dashed?: boolean;
  bg?: string;
  /** 收起的：宽度贴着里面那一行字。 */
  slim?: boolean;
  title?: string;
  onClick?: () => void;
  children: ReactNode;
}

export function StageCard(props: CardProps) {
  const { layout, cards } = useStage();
  if (layout.mode === "inline") return <InlineCard {...props} />;
  return cards ? createPortal(<MarginCard {...props} />, cards) : null;
}

function MarginCard({ id, spot, fresh, tone, live = false, dashed = false, bg, slim = false, title, onClick, children }: CardProps) {
  const { director, layout } = useStage();
  const box = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLDivElement>(null);
  const frame = useRef<SVGSVGElement>(null);
  const latest = useRef(spot);
  latest.current = spot;
  const { w, h } = useSize(inner);
  useLayoutEffect(() => director.addCard(id, box.current!, frame.current!, () => latest.current(), fresh), [director, id, fresh]);
  useLayoutEffect(() => director.setCard(id, { w, h, tone, live, dashed }), [director, id, w, h, tone, live, dashed, fresh]);
  return (
    <div
      ref={box}
      title={title}
      onClick={onClick}
      data-od-card={id}
      className={`od-card ${live ? "od-card-live" : ""} ${onClick ? "cursor-pointer" : ""}`}
      // 位置、大小、显隐都由 Director 直接写；React 只给底色（style 里的键不重叠）。
      style={{ background: bg }}
    >
      <div className="od-card-clip">
        <div ref={inner} style={{ width: slim ? "max-content" : layout.card.w, maxWidth: layout.card.w }}>{children}</div>
      </div>
      <svg ref={frame} aria-hidden width={1} height={1} className="pointer-events-none absolute left-0 top-0 overflow-visible" />
    </div>
  );
}

function InlineCard({ id, tone, live = false, fresh, bg, title, onClick, children }: CardProps) {
  const box = useRef<HTMLDivElement>(null);
  const { w, h } = useSize(box);
  return (
    <div ref={box} title={title} onClick={onClick} data-od-card={id} className={`od-card-inline ${fresh ? "enter-up" : ""} ${onClick ? "cursor-pointer" : ""}`} style={{ background: bg }}>
      {children}
      <SketchBox w={w} h={h} seed={seedOf(id) % 9973} tone={tone} active={live} />
    </div>
  );
}
