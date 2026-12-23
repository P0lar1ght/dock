// 1D 的「动画」：把这一轮在干什么演成一段手绘动画。盖在对话流那一块上，输入框照常在底下能用；
// 对话流原样留在后面，Esc 就回去。规则见 ../STYLE.md「1D 动画」。
//
// 分工：compile（对话 → 分镜）→ reel（排成片子）→ scene（画）→ player（放）。这里只接数据、画控件和那张 Markdown 纸。

import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type CSSProperties, type KeyboardEvent, type PointerEvent } from "react";
import { ChevronLeft, ChevronRight, Pause, Play, Radio, RotateCcw } from "lucide-react";
import { changesOfCall, pendingItems, subagentForToolCall, type ThreadState, type Turn } from "dock-core";
import { useEscape } from "../../../components/escape";
import { Markdown } from "../../../components/Markdown";
import { loadToolImage } from "../../../components/tools/parts";
import { useToolOutput, useWritingItems } from "../../../dock/liveTools";
import { useDarkTheme } from "../../../dock/prefs";
import { useApp, useDockClient, useSubagents, useTurnChanges } from "../../../dock/store";
import { askLine, parseTests, termLines } from "../one-d/acts";
import { agentPerson, type Person } from "../figure";
import { clockText, drawBar } from "./bar";
import { compile } from "./compile";
import { isShort, paperOf } from "./place";
import { Player } from "./player";
import { shotName, type Now } from "./scene";
import "./theater.css";

/** 有东西可演的一轮：你说了话，或者它动过手。 */
const showable = (t: Turn): boolean => t.items.some((i) => i.kind === "tool" || i.kind === "text" || i.kind === "reasoning");
const SPEEDS = [1, 1.5, 2] as const;

export interface TheaterProps {
  thread: ThreadState;
  threadId: string;
  person: Person;
  /** 看哪一轮；`null` = 最新那一轮。 */
  turnId: string | null;
  onTurn: (turnId: string | null) => void;
  onClose: () => void;
}

export function Theater({ thread, threadId, person, turnId, onTurn, onClose }: TheaterProps) {
  useEscape(true, onClose);
  const latest = useSettled(thread);
  const turns = useMemo(() => thread.turns.filter((t) => t === latest || showable(t)), [thread.turns, latest]);
  const at = turnId === null ? turns.length - 1 : turns.findIndex((t) => t.id === turnId);
  const turn = turns[at] ?? latest;
  // 你又发了一句：不管在看哪一轮，都转到现场。
  const newest = thread.turns[thread.turns.length - 1];
  const running = newest.status === "running" && newest.items.some((i) => i.kind === "user") ? newest.id : null;
  const seen = useRef(running);
  useEffect(() => {
    if (running && running !== seen.current) onTurn(null);
    seen.current = running;
  }, [running, onTurn]);
  const go = (by: number) => {
    const next = turns[at + by];
    if (next) onTurn(next === latest ? null : next.id);
  };
  return (
    <Stage key={turn.id} turn={turn} threadId={threadId} person={person} thread={thread}>
      {{ turn: at + 1, of: turns.length, go }}
    </Stage>
  );
}

/** 不是你开的下一轮（子代理带话回来）等这么久再翻过去：刚写给你的那张纸总得看两眼。 */
const LINGER_MS = 6000;
/** 正在看的「最新一轮」。 */
function useSettled(thread: ThreadState): Turn {
  const newest = thread.turns[thread.turns.length - 1];
  const [id, setId] = useState(newest.id);
  const shown = thread.turns.find((t) => t.id === id) ?? newest;
  const yours = newest.items.some((i) => i.kind === "user") || newest.items.length === 0;
  useEffect(() => {
    if (id === newest.id) return;
    const t = window.setTimeout(() => setId(newest.id), yours ? 0 : LINGER_MS);
    return () => window.clearTimeout(t);
  }, [id, newest.id, yours]);
  return shown;
}

interface Pages {
  turn: number;
  of: number;
  go: (by: number) => void;
}

function Stage({ turn, thread, threadId, person, children: pages }: { turn: Turn; thread: ThreadState; threadId: string; person: Person; children: Pages }) {
  const [player] = useState(() => new Player(person));
  const view = useSyncExternalStore(player.subscribe, player.getView);
  const canvas = useRef<HTMLCanvasElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const dark = useDarkTheme();
  const running = turn.status === "running";
  const cwd = useApp().sessions.find((s) => s.id === threadId)?.cwd ?? "";

  const writing = useWritingItems(running ? threadId : null);
  const changes = useTurnChanges(threadId);
  const beats = useMemo(() => compile(turn, { cwd, changed: (id) => changesOfCall(changes, id), ...(running ? { writing } : {}) }), [turn, cwd, changes, writing, running]);

  useLayoutEffect(() => player.attach(canvas.current!, stage.current!), [player]);
  useLayoutEffect(() => player.setPerson(person), [player, person]);
  useLayoutEffect(() => player.feed(beats, running ? turn : null, (turn.endedAt ?? turn.startedAt) - turn.startedAt), [player, beats, running, turn]);
  useLayoutEffect(() => player.setDark(dark), [player, dark]);

  // 台外的事：等你点头、命令正在吐的输出、截图。
  const busy = running ? turn.items.find((i) => i.kind === "tool" && i.status === "running") : undefined;
  const output = useToolOutput(running ? threadId : null, busy?.id ?? "");
  const pending = running ? pendingItems(thread)[0] : undefined;
  const asking = pending ? askLine(turn.items, pending) : "";
  const image = useStageImages(threadId);
  const said = useMemo<Now["output"]>(() => {
    if (!output) return null;
    const tests = parseTests(output.text);
    return { lines: termLines(output.text).filter((l) => l.trim()).slice(-10), pass: tests?.pass ?? 0, fail: tests?.fail ?? 0 };
  }, [output]);
  const subagents = useSubagents(threadId);
  const kid = useCallback<Now["kid"]>(
    (ref) => {
      const info = subagentForToolCall(subagents, ref)?.info ?? subagents.byId[ref]?.info;
      return agentPerson(info?.role ?? "", `${threadId}/${info?.agentId ?? ref}`);
    },
    [subagents, threadId],
  );
  useLayoutEffect(() => player.setSide({ asking, output: said, image, kid }), [player, asking, said, image, kid]);

  // 看回放：空格、左右键直接能用。看现场：光标留在输入框里。
  const [replaying] = useState(!running);
  useEffect(() => {
    if (replaying) root.current?.focus({ preventScroll: true });
  }, [replaying]);
  const onKeyDown = (e: KeyboardEvent) => {
    if (e.metaKey || e.ctrlKey || e.altKey || (e.target as HTMLElement).closest("button, a, input, textarea")) return;
    const act = { " ": () => player.toggle(), ArrowLeft: () => player.step(-1), ArrowRight: () => player.step(1) }[e.key];
    if (!act) return;
    e.preventDefault();
    e.stopPropagation();
    act();
  };

  const { paper, place } = view;
  const text = paper?.kind === "end" ? paper.text : turn.items.find((i) => i.kind === "text" && i.id === paper?.itemId);
  const words = typeof text === "string" ? text : text?.kind === "text" ? text.text : "";
  // 一两句话写大一点、摆在牌子正中。纸多大按片子里那份字算，和 canvas 画的框对得上。
  const short = !!paper && isShort(paper.text);
  const box = paperOf(place, paper?.text ?? "");
  const size = Math.round((short ? 25 : words.length < 420 ? 18 : 15.5) * Math.max(0.85, Math.min(1.1, place.k)));
  return (
    <div ref={root} tabIndex={-1} data-theater onKeyDown={onKeyDown} className="th-root enter-fade absolute inset-0 z-10 flex flex-col outline-none">
      <div ref={stage} className="relative min-h-0 flex-1 overflow-hidden">
        <canvas ref={canvas} aria-hidden className="absolute inset-0 size-full" />
        {paper && (
          <div
            key={paper.keys[0]}
            data-theater-paper
            data-short={short || undefined}
            className="th-paper thin-scroll enter-fade absolute select-text overflow-y-auto"
            style={{ left: (box.x + 6) * place.k, top: (box.y + 16) * place.k, width: (box.w - 12) * place.k, height: (box.h - 24) * place.k, "--chat-text": `${size}px`, fontSize: size } as CSSProperties}
          >
            {paper.kind === "end" ? <div className={paper.ok ? "text-ink-3" : "whitespace-pre-wrap text-[#c0392b]"}>{words}</div> : <Markdown text={words} live={running && paper.open} />}
          </div>
        )}
      </div>
      <Controls player={player} dark={dark} running={running} pages={pages} note={running ? thread.retryStatus : null} />
    </div>
  );
}

/** 台上要的截图：第一次用到才去取，取到之前是 `null`。 */
function useStageImages(threadId: string): Now["image"] {
  const dock = useDockClient();
  const got = useRef(new Map<string, HTMLImageElement | null>());
  return useCallback(
    (of) => {
      const key = `${threadId}/${of.itemId}/${of.index}`;
      const had = got.current.get(key);
      if (had !== undefined) return had;
      got.current.set(key, null);
      void loadToolImage(dock, threadId, of.itemId, of.index)
        .then(async (src) => {
          const img = new Image();
          img.src = src;
          await img.decode();
          got.current.set(key, img);
        })
        .catch(() => {});
      return null;
    },
    [dock, threadId],
  );
}

const BUTTON = "motion-colors flex size-8 shrink-0 items-center justify-center rounded-[8px] text-ink-3 enabled:hover:bg-[#f1f0ff] enabled:hover:text-[#6965db] disabled:opacity-30";

function Controls({ player, dark, running, pages, note }: { player: Player; dark: boolean; running: boolean; pages: Pages; note: string | null }) {
  const view = useSyncExternalStore(player.subscribe, player.getView);
  const [speed, setSpeed] = useState<(typeof SPEEDS)[number]>(1);
  const bar = useRef<HTMLCanvasElement>(null);
  const now = useRef<HTMLSpanElement>(null);
  const total = useRef<HTMLSpanElement>(null);
  const tip = useRef<HTMLDivElement>(null);
  const hover = useRef<number | null>(null);
  const held = useRef(false);

  useLayoutEffect(() => {
    const el = bar.current!;
    const ctx = el.getContext("2d");
    let [w, h] = [0, 0];
    const draw = () => {
      if (!ctx || !w) return;
      const { reel, t } = player;
      drawBar(ctx, reel, t, w, h, dark);
      const real = clockText(reel.realAt(t));
      if (now.current!.textContent !== real) now.current!.textContent = real;
      const all = clockText(reel.real);
      if (total.current!.textContent !== all) total.current!.textContent = all;
      el.setAttribute("aria-valuetext", `${real}，共 ${all}`);
      if (hover.current !== null) {
        const s = reel.at(reel.timeOf(hover.current * reel.real));
        tip.current!.textContent = s ? shotName(s) : "";
        const half = tip.current!.offsetWidth / 2;
        tip.current!.style.transform = `translateX(${Math.max(0, Math.min(w - half * 2, hover.current * w - half))}px)`;
      }
    };
    const size = () => {
      const res = window.devicePixelRatio || 1;
      [w, h] = [el.offsetWidth, el.offsetHeight];
      el.width = Math.round(w * res);
      el.height = Math.round(h * res);
      ctx?.setTransform(res, 0, 0, res, 0, 0);
      draw();
    };
    player.onFrame = draw;
    size();
    const ro = new ResizeObserver(size);
    ro.observe(el);
    return () => {
      ro.disconnect();
      player.onFrame = () => {};
    };
  }, [player, dark]);

  const at = (e: PointerEvent) => {
    const box = bar.current!.getBoundingClientRect();
    return Math.max(0, Math.min(1, (e.clientX - box.left) / box.width));
  };
  const point = (e: PointerEvent) => {
    hover.current = at(e);
    if (held.current) player.seek(player.reel.timeOf(hover.current * player.reel.real));
    else player.onFrame();
  };
  const live = running && view.follow;
  return (
    <div className="th-controls relative mx-auto flex w-full max-w-[980px] shrink-0 items-center gap-1.5 px-4 pb-1.5">
      {pages.of > 1 && (
        <>
          <button type="button" title="上一轮" aria-label="上一轮" disabled={pages.turn <= 1} onClick={() => pages.go(-1)} className={BUTTON}>
            <ChevronLeft size={17} />
          </button>
          <span className="sw-hand shrink-0 whitespace-nowrap text-[14px] tabular-nums text-ink-4" title="第几轮对话">
            {pages.turn}/{pages.of}
          </span>
          <button type="button" title="下一轮" aria-label="下一轮" disabled={pages.turn >= pages.of} onClick={() => pages.go(1)} className={BUTTON}>
            <ChevronRight size={17} />
          </button>
        </>
      )}
      <button type="button" title={view.ended ? "再放一遍（空格）" : view.playing ? "暂停（空格）" : "播放（空格）"} aria-label={view.ended ? "再放一遍" : view.playing ? "暂停" : "播放"} onClick={() => player.toggle()} className={BUTTON}>
        {view.ended ? <RotateCcw size={16} /> : view.playing ? <Pause size={16} /> : <Play size={16} />}
      </button>
      <span ref={now} title="真实里过了多久" className="sw-hand w-[42px] shrink-0 text-right text-[15px] tabular-nums text-ink-2" />
      <div className="relative min-w-0 flex-1">
        <canvas
          ref={bar}
          role="slider"
          aria-label="进度"
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={0}
          tabIndex={0}
          onPointerDown={(e) => {
            e.currentTarget.setPointerCapture(e.pointerId);
            held.current = true;
            point(e);
          }}
          onPointerMove={point}
          onPointerUp={() => (held.current = false)}
          onPointerCancel={() => (held.current = false)}
          onPointerEnter={() => tip.current!.setAttribute("data-on", "")}
          onPointerLeave={() => {
            if (!held.current) hover.current = null;
            tip.current!.removeAttribute("data-on");
          }}
          className="block h-6 w-full cursor-pointer touch-none outline-none"
        />
        <div ref={tip} aria-hidden className="th-tip sw-island sw-hand pointer-events-none absolute bottom-[26px] left-0 max-w-[320px] truncate rounded-[8px] bg-white px-2 py-1 text-[13px] text-ink-2" />
      </div>
      <span ref={total} className="sw-hand w-[42px] shrink-0 text-[15px] tabular-nums text-ink-4" />
      {running ? (
        <button
          type="button"
          title={live ? "正在看现场" : "回到正在发生的地方"}
          disabled={live}
          onClick={() => player.catchUp()}
          className={`motion-colors flex h-8 shrink-0 items-center gap-1 whitespace-nowrap rounded-[8px] px-2 text-[13px] ${live ? "text-[#e03131]" : "text-ink-3 hover:bg-[#f1f0ff] hover:text-[#6965db]"}`}
        >
          <Radio size={14} />
          {live ? "现场" : "回到现场"}
        </button>
      ) : (
        <button
          type="button"
          title="放多快"
          onClick={() => {
            const next = SPEEDS[(SPEEDS.indexOf(speed) + 1) % SPEEDS.length];
            setSpeed(next);
            player.speed = next;
          }}
          className="motion-colors h-8 w-[46px] shrink-0 rounded-[8px] text-[13px] tabular-nums text-ink-3 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          {speed}×
        </button>
      )}
      {note && <span className="sw-hand absolute -top-6 left-1/2 -translate-x-1/2 whitespace-nowrap text-[14px] text-ink-3">{note}</span>}
    </div>
  );
}
