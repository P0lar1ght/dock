// 1D 舞台：把经典的对话流摆成「一个小人边干边讲」——正文一列在中间，动作写成一行行，右边的卡演它在干什么，
// 左边站着小人、钉着 TODO。对话流还是那一份（components/Transcript）：滚动、补历史、分叉、撤回、出错都是它的，
// 这里只经 TranscriptOptionsContext 换画法。规则见 ../STYLE.md「1D 舞台」。

import { useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { pendingItems, visibleReasoningText, type PendingItem, type ThreadState, type TurnItem } from "dock-core";
import { TranscriptOptionsContext, type TranscriptStage } from "../../../components/Transcript";
import { useWritingItems } from "../../../dock/liveTools";
import { lastSentence } from "../nodes";
import { THOUGHT, TONES } from "../theme";
import { called, itemForPermission, kindOf, parseTests, type ActKind } from "./acts";
import { StageChanges } from "./changes";
import { Claims, StageContext, useStage, type StageValue } from "./context";
import { Director, type Cast } from "./director";
import { ellipsePath } from "./ink";
import { bubbleFits, cloudWidth, stageLayout } from "./place";
import { StageReply } from "./reply";
import { ActRow } from "./row";
import { SketchBox, useBoil, useSize } from "./sketch";
import { StageReasoning, StageText } from "./text";
import { TodoSheet } from "./todo";
import "./one-d.css";

/** 宽度按这么多像素一档：拖窗口时不用每个像素都重排整段对话。 */
const STEP = 8;
/** 说完之后高兴多久。 */
const CHEER_MS = 1600;

export function OneDStage({ threadId, children }: { threadId: string; children: ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    const el = box.current!;
    // offsetWidth 不受开场放大的影响。
    const read = () => setWidth(Math.floor(el.offsetWidth / STEP) * STEP);
    read();
    const ro = new ResizeObserver(read);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const layout = useMemo(() => stageLayout(width || 1200), [width]);
  const [director] = useState(() => new Director(layout));
  const [claims] = useState(() => new Claims());
  useLayoutEffect(() => director.setLayout(layout), [director, layout]);
  const [cards, setCards] = useState<HTMLElement | null>(null);
  const value = useMemo<StageValue>(() => ({ director, layout, threadId, cards, setCards, claims }), [director, layout, threadId, cards, claims]);

  const base = useContext(TranscriptOptionsContext);
  const options = useMemo(() => {
    const { x, w } = layout.col;
    const stage: TranscriptStage = {
      column: { marginLeft: x, width: w },
      // 输入框两侧自带 16px 外边距：比正文列宽 32px，边框才和正文对齐。
      composer: { marginLeft: x - 16, width: w + 32 },
      Tool: ActRow,
      Reasoning: StageReasoning,
      Text: StageText,
      Reply: StageReply,
      Changes: StageChanges,
      Layer: StageLayer,
      claims,
    };
    return { ...base, stage };
  }, [base, layout, claims]);
  return (
    <StageContext.Provider value={value}>
      <TranscriptOptionsContext.Provider value={options}>
        <div ref={box} data-od-mode={layout.mode} className="od-stage relative flex min-h-0 min-w-0 flex-1 flex-col" style={{ "--od-x": `${layout.col.x}px`, "--od-w": `${layout.col.w}px` } as React.CSSProperties}>
          {width > 0 && children}
          <TodoSheet />
        </div>
      </TranscriptOptionsContext.Provider>
    </StageContext.Provider>
  );
}

// ---- 跟着对话流滚的一层：卡片、箭头、小人 ----

type Bubble = { kind: "think" | "ask" | "bad"; text: string } | null;

const POSES: Record<ActKind, Pick<Cast, "pose" | "face" | "prop">> = {
  search: { pose: "look", face: "right", prop: "lens" },
  read: { pose: "read", face: "down", prop: "paper" },
  edit: { pose: "write", face: "down", prop: "pencil" },
  write: { pose: "write", face: "down", prop: "pencil" },
  shell: { pose: "wait", face: "right", prop: "" },
  todo: { pose: "list", face: "left", prop: "pencil" },
  agent: { pose: "send", face: "right", prop: "" },
  web: { pose: "look", face: "right", prop: "lens" },
  other: { pose: "look", face: "right", prop: "" },
};
const STAND = { pose: "stand", face: "right", prop: "", asking: false } as const;

/** 对话走到哪了 → 小人站哪、什么姿势、说什么。 */
function direct(thread: ThreadState, items: readonly TurnItem[], claimed: string | null, pending: PendingItem | null, cheering: boolean): { cast: Cast; bubble: Bubble } {
  const turn = thread.turns[thread.turns.length - 1];
  if (!turn) return { cast: { ...STAND, at: null, busy: false }, bubble: null };
  const shown = items.filter((i) => i.kind === "tool" || i.kind === "text" || i.kind === "reasoning");
  const last = shown[shown.length - 1];
  const at = last?.id ?? turn.id;
  if (turn.status !== "running") {
    if (turn.status === "failed") return { cast: { at, pose: "oops", face: "sad", prop: "", busy: false, asking: false }, bubble: null };
    return { cast: { ...STAND, at, pose: cheering ? "cheer" : "stand", face: cheering ? "joy" : "ok", busy: cheering }, bubble: null };
  }
  if (pending) {
    const tool = items.find((i) => i.id === claimed);
    const kind = tool?.kind === "tool" ? kindOf(called(tool).name) : "other";
    const text = pending.kind !== "permission" ? "想问你一句" : kind === "shell" ? "能跑吗？" : kind === "edit" || kind === "write" ? "能改吗？" : "可以吗？";
    return { cast: { at: claimed ?? at, pose: "ask", face: "o", prop: "", busy: true, asking: true }, bubble: { kind: "ask", text } };
  }
  const base = { ...STAND, at, busy: true };
  if (!last) return { cast: base, bubble: null };
  if (last.kind === "reasoning") {
    if (last.endedAt !== null) return { cast: base, bubble: null };
    const said = lastSentence(visibleReasoningText(last.text), 0);
    return { cast: { ...base, pose: "think", face: "down" }, bubble: said ? { kind: "think", text: said } : null };
  }
  if (last.kind === "text") return { cast: base, bubble: null };
  if (last.kind === "tool") {
    if (last.status === "failed") {
      const tests = parseTests(last.output);
      return { cast: { ...base, pose: "oops", face: "sad" }, bubble: { kind: "bad", text: tests?.fail ? `挂了 ${tests.fail} 个` : "没成" } };
    }
    if (last.status !== "running") return { cast: base, bubble: null };
    // 并行的几个：站在最上面还没完的那一条旁边。
    const first = shown.find((i) => i.kind === "tool" && i.status === "running") ?? last;
    return { cast: { ...base, at: first.id, ...POSES[first.kind === "tool" ? kindOf(called(first).name) : "other"] }, bubble: null };
  }
  return { cast: base, bubble: null };
}

function StageLayer({ thread, threadId }: { thread: ThreadState; threadId: string }) {
  const { director, layout, claims, setCards } = useStage();
  const root = useRef<HTMLDivElement>(null);
  const ink = useRef<SVGSVGElement>(null);
  const folk = useRef<SVGSVGElement>(null);
  const cloud = useRef<HTMLDivElement>(null);
  const turn = thread.turns[thread.turns.length - 1];
  const running = turn?.status === "running";
  const writing = useWritingItems(running ? threadId : null);
  const items = useMemo(() => [...(turn?.items ?? []), ...writing], [turn, writing]);

  useLayoutEffect(() => {
    const content = root.current!.parentElement!;
    return director.mount({ content, ink: ink.current!, folk: folk.current!, cloud: cloud.current });
  }, [director]);
  useLayoutEffect(() => director.setLayout(layout), [director, layout]);

  // 等批准的那条画到它那次调用的卡上。
  const pending = running ? (pendingItems(thread)[0] ?? null) : null;
  const claimed = pending ? itemForPermission(turn?.items ?? [], pending) : null;
  useLayoutEffect(() => {
    claims.set(pending && claimed ? { pending, itemId: claimed } : null);
  }, [claims, pending, claimed]);

  // 看着它跑完的：高兴一下再站好。
  const [cheering, setCheering] = useState(false);
  const was = useRef(running);
  useEffect(() => {
    const finished = was.current && !running && turn?.status === "completed";
    was.current = running;
    // 开跑、跑完时折叠区、留白都在动：那一会儿每帧重量。
    director.settle(900);
    if (!running) director.setLatest(null);
    if (!finished) return;
    setCheering(true);
    const t = window.setTimeout(() => setCheering(false), CHEER_MS);
    return () => window.clearTimeout(t);
  }, [director, running, turn?.status]);

  const { cast, bubble } = direct(thread, items, claimed, pending, cheering);
  useLayoutEffect(() => director.setCast(cast));
  const room = cloudWidth(layout);
  return (
    <div ref={root} aria-hidden={false} className="pointer-events-none absolute inset-0">
      <svg ref={ink} aria-hidden width={1} height={1} className="absolute left-0 top-0 overflow-visible" />
      <div ref={setCards} className="absolute left-0 top-0" />
      <svg ref={folk} aria-hidden width={1} height={1} className="absolute left-0 top-0 overflow-visible" />
      <div ref={cloud} aria-hidden className="absolute left-0 top-0 w-max">
        {bubble && (bubble.kind === "think" ? room > 0 && <Cloud text={bubble.text} width={room} /> : bubbleFits(layout) && <Say text={bubble.text} tone={TONES[bubble.kind === "ask" ? "waiting" : "failed"]} />)}
      </div>
    </div>
  );
}

const CLOUD_H = 96;
function Cloud({ text, width }: { text: string; width: number }) {
  const boil = useBoil(true);
  return (
    <div className="enter-fade relative flex items-center justify-center" style={{ width, height: CLOUD_H }}>
      <svg aria-hidden width={width} height={CLOUD_H} className="absolute inset-0 overflow-visible">
        <path d={ellipsePath(width / 2, CLOUD_H / 2, width / 2 - 4, CLOUD_H / 2 - 5, boil)} stroke={THOUGHT.stroke} strokeWidth={1.6} fill={THOUGHT.bg} />
        <path d={ellipsePath(width + 7, CLOUD_H - 24, 5, 5, boil + 2, 7)} stroke={THOUGHT.stroke} strokeWidth={1.4} fill={THOUGHT.bg} />
        <path d={ellipsePath(width + 18, CLOUD_H - 17, 3, 3, boil + 4, 6)} stroke={THOUGHT.stroke} strokeWidth={1.3} fill={THOUGHT.bg} />
      </svg>
      <span className="sw-hand relative line-clamp-3 px-[15%] text-center text-[14px] leading-[1.35]" style={{ color: THOUGHT.stroke }}>
        {text}
      </span>
    </div>
  );
}

function Say({ text, tone }: { text: string; tone: { stroke: string; bg: string } }) {
  const ref = useRef<HTMLDivElement>(null);
  const { w, h } = useSize(ref);
  return (
    <div ref={ref} className="enter-fade relative px-3 py-1.5" style={{ background: tone.bg, borderRadius: 9 }}>
      <SketchBox w={w} h={h} seed={5} tone={tone.stroke} active width={1.6} />
      <svg aria-hidden width={14} height={12} className="absolute left-full top-1/2 -ml-[3px] -mt-1.5 overflow-visible">
        <path d="M 0 1 L 13 6 L 0 11" stroke={tone.stroke} strokeWidth={1.5} fill={tone.bg} strokeLinejoin="round" />
      </svg>
      <span className="sw-hand relative whitespace-nowrap text-[16px]" style={{ color: tone.stroke }}>
        {text}
      </span>
    </div>
  );
}
