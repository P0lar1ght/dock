// TODO：钉在左边的一张纸。新的一条由铅笔写上去，做完的打勾划掉；全做完、或者地方不够时收成一个小标签。

import { useEffect, useRef, useState } from "react";
import type { ThreadState } from "dock-core";
import type { TodoStatus } from "../../../components/tools/specs";
import { useThreadSelector } from "../../../dock/store";
import { liveOf } from "../nodes";
import { CARD_BG, INK, TODO_TONES, TONES, ex } from "../theme";
import { useStage } from "./context";
import { ring, roughPath, wobble } from "./ink";
import { SHEET } from "./place";
import { SketchBox, useBoil, useSize, Written } from "./sketch";

type Todo = { status: TodoStatus; text: string };

const todosOf = (t: ThreadState): Todo[] => liveOf(t).todos;
const sameTodos = (a: Todo[], b: Todo[]) => a === b || (a.length === b.length && a.every((t, i) => t.status === b[i].status && t.text === b[i].text));
const runningOf = (t: ThreadState) => t.turns[t.turns.length - 1]?.status === "running";
const settled = (s: TodoStatus) => s === "completed" || s === "cancelled";

export function TodoSheet() {
  const { layout, threadId } = useStage();
  const todos = useThreadSelector(threadId, todosOf, sameTodos) ?? [];
  // 打开这个会话时就有的清单直接在那儿；之后才列出来的由笔写上去。
  const [watching, setWatching] = useState(false);
  useEffect(() => {
    const t = window.setTimeout(() => setWatching(true), 400);
    return () => window.clearTimeout(t);
  }, []);
  return layout.todo !== "none" && todos.length > 0 ? <Sheet todos={todos} write={watching} /> : null;
}

function Sheet({ todos, write }: { todos: Todo[]; write: boolean }) {
  const { layout, threadId, director } = useStage();
  const running = useThreadSelector(threadId, runningOf) ?? false;
  const box = useRef<HTMLDivElement>(null);
  const { w, h } = useSize(box);
  const allDone = todos.length > 0 && todos.every((t) => settled(t.status));
  // 点过就听你的；没点过：地方不够、或者全做完了就收着。
  const [pinned, setPinned] = useState<boolean | null>(null);
  useEffect(() => setPinned(null), [allDone]);
  const open = pinned ?? (layout.todo === "sheet" && !(allDone && !running));
  useEffect(() => {
    director.sheetBottom = open ? 12 + h : 0;
    director.invalidate();
    return () => void (director.sheetBottom = 0);
  }, [director, open, h]);
  const done = todos.filter((t) => t.status === "completed").length;
  const now = todos.find((t) => t.status === "in_progress");
  const tone = allDone ? TONES.done.stroke : running ? INK : TONES.idle.stroke;
  return (
    <div ref={box} data-od-todo className="od-sheet enter-fade" style={{ left: SHEET.x, top: 12, width: open ? SHEET.w : undefined, background: CARD_BG }}>
      <SketchBox w={w} h={h} seed={31} tone={tone} active={running && !allDone && open} />
      {open && (
        <svg aria-hidden width={1} height={1} className="pointer-events-none absolute left-1/2 top-0 overflow-visible">
          <path d={ring(0, 1, 5, 2, 0.6)} stroke={INK} strokeWidth={1.3} fill={ex("#ff8787")} />
        </svg>
      )}
      <button type="button" onClick={() => setPinned(!open)} title={open ? "收起" : (now?.text ?? "展开")} className="sw-hand relative flex h-10 w-full items-center gap-3 px-4 text-left text-[17px] text-ink hover:text-[#6965db]">
        <span className="shrink-0">要做的</span>
        {!open && now && layout.todo === "sheet" && <span className="max-w-[150px] truncate text-[14px] text-ink-3">{now.text}</span>}
        <span className="ml-auto text-[15px] tabular-nums" style={{ color: allDone ? TONES.done.text : TONES.idle.text }}>
          {done}/{todos.length}
        </span>
      </button>
      {open && (
        <div className="thin-scroll relative flex max-h-[min(46vh,420px)] flex-col gap-1 overflow-y-auto px-3.5 pb-3">
          {todos.map((t, i) => (
            <Line key={`${i}:${t.text}`} todo={t} index={i} write={write} active={running} />
          ))}
        </div>
      )}
    </div>
  );
}

const BOX = roughPath("M 3 4 l 14 0 l 0 14 l -14 0 Z", 5, 0.8);
function Line({ todo, index, write, active }: { todo: Todo; index: number; write: boolean; active: boolean }) {
  const [fresh] = useState(write);
  const doing = todo.status === "in_progress";
  const boil = useBoil(doing && active);
  const tone = TODO_TONES[todo.status];
  const done = settled(todo.status);
  const line = useRef<HTMLDivElement>(null);
  // 清单长：正在做的那条滚进来。只动清单自己。
  useEffect(() => {
    const el = line.current;
    const box = el?.parentElement;
    if (!doing || !el || !box) return;
    if (el.offsetTop < box.scrollTop || el.offsetTop + el.offsetHeight > box.scrollTop + box.clientHeight) box.scrollTop = el.offsetTop - box.clientHeight / 2;
  }, [doing]);
  const pen = { fill: "none", strokeLinecap: "round", pathLength: 1, className: write ? "od-draw" : undefined } as const;
  return (
    <div ref={line} title={tone.label} className="flex items-start gap-2.5">
      <svg aria-hidden width={20} height={22} className="mt-[3px] shrink-0 overflow-visible">
        {doing && <path {...pen} d={wobble([[5, 16], [10, 6], [10, 17], [16, 7]], boil + 1, 1)} stroke={ex("#74c0fc")} strokeWidth={2} />}
        <path d={BOX} stroke={tone.stroke} strokeWidth={1.4} fill="none" strokeDasharray={tone.dashed ? "3 3" : undefined} />
        {todo.status === "completed" && <path {...pen} d="M 4 10 L 9 16 L 20 -1" stroke={tone.stroke} strokeWidth={2.4} />}
      </svg>
      <span className={`sw-hand min-w-0 break-words text-[15.5px] leading-[1.6] ${done ? "od-crossed opacity-55" : ""} ${done && write ? "od-crossing" : ""}`} style={doing ? { color: TONES.running.stroke } : undefined}>
        <Written text={todo.text} write={fresh} delay={index * 260} />
      </span>
    </div>
  );
}
