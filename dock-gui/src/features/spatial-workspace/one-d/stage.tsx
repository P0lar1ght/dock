// 1D 舞台：把经典的对话流摆成「一个小人边干边讲」——正文一列在中间，动作写成一行行，右边的卡演它在干什么，
// 左边站着小人、钉着 TODO。对话流还是那一份（components/Transcript）：滚动、补历史、分叉、撤回、出错都是它的，
// 这里只经 TranscriptOptionsContext 换画法。规则见 ../STYLE.md「1D 舞台」。

import { useCallback, useContext, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { Play } from "lucide-react";
import { pendingItems, visibleReasoningText, type PendingItem, type ThreadState, type Turn, type TurnItem } from "dock-core";
import { TranscriptOptionsContext, type TranscriptStage } from "../../../components/Transcript";
import { doingOf, type Doing } from "../../../dock/activity";
import { useWritingItems } from "../../../dock/liveTools";
import { useDarkTheme } from "../../../dock/prefs";
import type { Person } from "../figure";
import { lastSentence } from "../nodes";
import { Theater } from "../theater/Theater";
import { THOUGHT, TONES } from "../theme";
import { askLine, itemForPermission, parseTests } from "./acts";
import { StageChanges } from "./changes";
import { Claims, StageContext, useStage, type StageValue } from "./context";
import { Director } from "./director";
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

/** 正在用动画看这个会话（theater/）：看哪一轮，`null` = 最新那一轮。没在看是 `null`。 */
export type Showing = { turnId: string | null } | null;

/**
 * `person`：左边站着的是谁——和 2D 画布上那个会话是同一个人。
 * `showing`：换成动画看。对话流照常挂着、照常往下走，只是看不见：回来时接着看。
 */
export function OneDStage({ threadId, person, showing, onShow, children }: { threadId: string; person: Person; showing: Showing; onShow: (next: Showing) => void; children: ReactNode }) {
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
  const value = useMemo<StageValue>(() => ({ director, layout, threadId, person, cards, setCards, claims, showing, onShow }), [director, layout, threadId, person, cards, claims, showing, onShow]);
  const covered = showing !== null;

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
      Replay: ReplayButton,
      Cover: covered ? StageCover : null,
      claims,
    };
    return { ...base, stage };
  }, [base, layout, claims, covered]);
  return (
    <StageContext.Provider value={value}>
      <TranscriptOptionsContext.Provider value={options}>
        <div ref={box} data-od-mode={layout.mode} data-theater-on={covered ? "" : undefined} className="od-stage relative flex min-h-0 min-w-0 flex-1 flex-col" style={{ "--od-x": `${layout.col.x}px`, "--od-w": `${layout.col.w}px` } as React.CSSProperties}>
          {width > 0 && children}
          <div inert={covered} className={covered ? "opacity-0" : "contents"}>
            <TodoSheet />
            <Perch director={director} />
          </div>
        </div>
      </TranscriptOptionsContext.Provider>
    </StageContext.Provider>
  );
}

/** 盖在对话流上的动画。 */
function StageCover({ thread, threadId }: { thread: ThreadState; threadId: string }) {
  const { person, showing, onShow } = useStage();
  const turn = useCallback((turnId: string | null) => onShow({ turnId }), [onShow]);
  const close = useCallback(() => onShow(null), [onShow]);
  return <Theater thread={thread} threadId={threadId} person={person} turnId={showing?.turnId ?? null} onTurn={turn} onClose={close} />;
}

/** 「用时」那一行右边：把这一轮用动画放一遍。 */
function ReplayButton({ turn }: { turn: Turn }) {
  const { onShow } = useStage();
  return (
    <button
      type="button"
      title="把这一轮用动画放一遍"
      onClick={() => onShow({ turnId: turn.id })}
      className="motion-colors flex shrink-0 items-center gap-1 rounded-[7px] px-1.5 py-0.5 text-[13.5px] text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
    >
      <Play size={12} />
      回放
    </button>
  );
}

/** 窄的时候小人待的地方：从输入框后面探出来，底边就是输入框的上沿（位置由 director 写）。 */
function Perch({ director }: { director: Director }) {
  const el = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    director.setPerch(el.current);
    return () => director.setPerch(null);
  }, [director]);
  return (
    <div ref={el} aria-hidden className="pointer-events-none absolute left-0 top-0 overflow-hidden" style={{ width: 130, height: 150, marginLeft: -72, visibility: "hidden" }}>
      <div className="absolute" style={{ left: 65, bottom: 0 }} />
    </div>
  );
}

// ---- 跟着对话流滚的一层：卡片、箭头、小人 ----

type Bubble = { kind: "think" | "ask" | "bad"; text: string } | null;

/** 对话走到哪了 → 小人在干什么、说什么。站哪跟着那一条走（`doing.at`）；等批准时站在那次调用旁边。 */
function direct(thread: ThreadState, items: readonly TurnItem[], extra: readonly TurnItem[], claimed: string | null, pending: PendingItem | null): { doing: Doing; bubble: Bubble } {
  const doing = doingOf(thread, extra);
  if (pending) {
    return { doing: { ...doing, at: claimed ?? doing.at }, bubble: { kind: "ask", text: askLine(items, pending) } };
  }
  const last = items.find((i) => i.id === doing.at);
  if (doing.kind === "think" && last?.kind === "reasoning" && last.endedAt === null) {
    const said = lastSentence(visibleReasoningText(last.text), 0);
    return { doing, bubble: said ? { kind: "think", text: said } : null };
  }
  if (doing.kind === "oops" && last?.kind === "tool") {
    const tests = parseTests(last.output);
    return { doing, bubble: { kind: "bad", text: tests?.fail ? `挂了 ${tests.fail} 个` : "没成" } };
  }
  return { doing, bubble: null };
}

function StageLayer({ thread, threadId }: { thread: ThreadState; threadId: string }) {
  const { director, layout, person, claims, setCards, showing } = useStage();
  const root = useRef<HTMLDivElement>(null);
  const ink = useRef<SVGSVGElement>(null);
  const trail = useRef<SVGSVGElement>(null);
  const folk = useRef<HTMLDivElement>(null);
  const cloud = useRef<HTMLDivElement>(null);
  const turn = thread.turns[thread.turns.length - 1];
  const running = turn?.status === "running";
  const writing = useWritingItems(running ? threadId : null);
  const items = useMemo(() => [...(turn?.items ?? []), ...writing], [turn, writing]);

  useLayoutEffect(() => {
    const content = root.current!.parentElement!;
    return director.mount({ content, ink: ink.current!, trail: trail.current!, folk: folk.current!, cloud: cloud.current });
  }, [director]);
  useLayoutEffect(() => director.setLayout(layout), [director, layout]);

  // 等批准的那条画到它那次调用的卡上。
  const pending = running ? (pendingItems(thread)[0] ?? null) : null;
  const claimed = pending ? itemForPermission(turn?.items ?? [], pending) : null;
  const covered = showing !== null;
  useLayoutEffect(() => {
    // 正用动画看着：没有那张卡，照常出在输入框上面。
    claims.set(pending && claimed && !covered ? { pending, itemId: claimed } : null);
  }, [claims, pending, claimed, covered]);

  useEffect(() => {
    // 开跑、跑完时折叠区、留白都在动：那一会儿每帧重量。
    director.settle(900);
    if (!running) director.setLatest(null);
  }, [director, running]);

  const { doing, bubble } = useMemo(() => direct(thread, items, writing, claimed, pending), [thread, items, writing, claimed, pending]);
  useLayoutEffect(() => director.setCast(person, doing.at, doing), [director, person, doing]);
  const dark = useDarkTheme();
  useLayoutEffect(() => director.setDark(dark), [director, dark]);
  const room = cloudWidth(layout);
  return (
    <div ref={root} aria-hidden={false} className="pointer-events-none absolute inset-0">
      <svg ref={ink} aria-hidden width={1} height={1} className="absolute left-0 top-0 overflow-visible" />
      <div ref={setCards} className="absolute left-0 top-0" />
      <svg ref={trail} aria-hidden width={1} height={1} className="absolute left-0 top-0 overflow-visible" />
      <div ref={folk} aria-hidden className="absolute left-0 top-0 size-0" />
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
