// 对话流：按 dock-core 的轮次（`Turn`）渲染。形态参考用户给的截图（Codex 式）：
// 不标「用户 / 助手」；用户消息右侧灰气泡，隔久了中间插日期；一轮结束后过程折进
// 「用时 X ›」，只露最后的回复。一轮的结果、用时、错误原文都来自 Dock，不在这里推导。
// 工具卡：wonder-ui/tools/*。动效见 docs/MOTION.md。

import {
  createContext,
  memo,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentType,
  type CSSProperties,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";
import {
  AlertCircle,
  ArrowDown,
  Check,
  ChevronRight,
  CircleCheck,
  CircleSlash,
  Copy,
  CornerDownRight,
  GitBranch,
  Goal,
  Image as ImageIcon,
  LoaderCircle,
  Undo2,
} from "lucide-react";
import type { ThreadState, Turn, TurnItem } from "dock-core";
import { turnHasActivity } from "dock-core";
import { prefs, usePrefs } from "../dock/prefs";
import { useApp, useDockStore } from "../dock/store";
import { useWritingItems, type WritingItem } from "../dock/liveTools";
import { forksByTurn } from "../dock/lineage";
import { waitingTool, type WaitingTool } from "../dock/waiting";
import type { SessionSummary } from "../model";
import { stripImageChips } from "../dock/chips";
import { fetchUserImage } from "../dock/userImages";
import { formatElapsed, formatTokens } from "./chrome";
import { ImageViewer } from "./ImageViewer";
import { describeImage } from "./imageInput";
import { Markdown } from "./Markdown";
import { Reasoning } from "./Reasoning";
import { permissionParts, trustPrompt } from "../dock/permission";
import { ToolCard, formatSeconds } from "./ToolCard";
import { toolCardFeatures, useToolCardRevision, useTurnFooters, type TurnChangesView } from "../features/registry";
import { CompactionCard } from "./CompactionCard";
import { SideNoteCard } from "./SideNoteCard";
import { parseCodeCheck } from "../dock/codeCheck";
import { AgentBubble, AgentTurnEnd, handleOf, MAIN_HANDLE, SystemReminderRow } from "./AgentMessage";
import { CodeCheckRow } from "./CodeCheckRow";
import { useSubagents } from "../dock/store";
import { isSubagentCall, SubagentCard, SubagentGroup } from "./SubagentCard";
import { RewindConfirm } from "./SessionMenu";
import { PathLinkContext } from "./markdown/pathLink";
import { usePathLinker } from "./markdown/usePathLinker";
import { NAV_ATTR, navEntries, TurnNav } from "./TurnNav";

/** 阅读列宽：宽窗口里对话和输入框居中、行不拉太长（SessionPane 的输入区用同一个值）。 */
export const READING_WIDTH = "max-w-[780px]";
export const COMPOSER_WIDTH = "max-w-[812px]";
/** 你发的消息超过这么多行先折起来。 */
const BUBBLE_LINES = 10;

/** 离底部这么近才自动跟随；用户往上翻了就不打扰。 */
const STICK_PX = 80;
/** 「回到底部」/ 跳到某条消息的动画时长。 */
const GLIDE_MS = 280;
/** 跳到某条消息时，它的顶边离视口上沿留这么多。 */
const JUMP_GAP = 16;
/** 两轮用户消息隔这么久，中间插一行日期。 */
const DATE_GAP_MS = 30 * 60 * 1000;
/** 打开会话先画最近这么多轮（长会话几百轮全画要卡好几百毫秒）；往上翻快到顶再一批批补。 */
const INITIAL_TURNS = 12;
const MORE_TURNS = 12;
/** 离顶部这么近就补更早的轮次（不等真碰到顶，补的时候看不出停顿）。 */
const MORE_MARGIN_PX = 800;
/** 点了展开 / 收起之后这么久按点的那个按钮对齐（盖过折叠动画 --dur-base）。 */
const ANCHOR_MS = 500;

type UserItem = Extract<TurnItem, { kind: "user" }>;

/** 当前对话流是哪个线程：气泡按它找本窗口发出去的图的预览。 */
const ThreadIdContext = createContext("");
/** 正在流的那段回复（一轮在跑、最后一条是正文）：末尾挂光标。 */
const LiveTextContext = createContext<string | null>(null);
/** 停着等用户的那次工具调用（见 dock/waiting.ts）：那一行写「等你批准」，不转圈计时。 */
const WaitingToolContext = createContext<WaitingTool | null>(null);

/**
 * 嵌在别处用的对话流（侧边聊天面板）的开关；会话区用默认值。
 * - `compact`：窄面板里左右留白小一点。
 * - `rewind`：用户气泡能不能撤回（侧边聊天不行：撤回会按整份日志重建，把主线快照带出来）。
 * - `fork`：每轮结束处能不能「从这里分叉」（侧边聊天不行：它不落盘，Dock 也不让分叉）。
 * - `ReplyActions`：每轮结束后、回复下面的一行小操作（悬停出现）。
 * - `filesThreadId`：回复里的文件路径按哪个会话的目录打开（侧边聊天用主会话的；默认就是这个线程）。
 * - `stage`：换一套画法（Spatial 的 1D 舞台）。滚动、补历史、折叠、分叉、撤回、出错都还是这里的。
 */
export interface TranscriptOptions {
  compact: boolean;
  rewind: boolean;
  fork: boolean;
  ReplyActions: ComponentType<{ text: string }> | null;
  filesThreadId?: string;
  stage?: TranscriptStage;
}

type ToolItem = Extract<TurnItem, { kind: "tool" }>;

/** 对话流的一套画法：谁给了就用谁画，没给的地方照旧。组件要是固定的引用（换了会整段重挂）。 */
export interface TranscriptStage {
  /** 正文列 / 输入区放在哪（不再居中）。 */
  column: CSSProperties;
  composer: CSSProperties;
  /** 一次工具调用（含派子代理、模型还在写参数的那些）。 */
  Tool: ComponentType<{ item: ToolItem | WritingItem; threadId: string }>;
  Reasoning: ComponentType<{ item: Extract<TurnItem, { kind: "reasoning" }> }>;
  /** 包在一段正文外面。`live` = 正在流。 */
  Text: ComponentType<{ item: Extract<TurnItem, { kind: "text" }>; live: boolean; children: ReactNode }>;
  /** 包在一轮的回复外面。 */
  Reply: ComponentType<{ turn: Turn; threadId: string; children: ReactNode }>;
  /** 一轮改了哪些文件。 */
  Changes: ComponentType<TurnChangesView>;
  /** 铺在对话内容上、跟着一起滚的一层（内容是它的定位父级，正文列左上角是原点）。 */
  Layer: ComponentType<{ thread: ThreadState; threadId: string }>;
  /** 「用时」那一行右边的操作。 */
  Replay: ComponentType<{ turn: Turn }>;
  /** 整个盖住对话流的另一种看法（1D 的动画）；没在看是 `null`。盖着时对话流照常挂着，只是看不见、点不到。 */
  Cover: ComponentType<{ thread: ThreadState; threadId: string }> | null;
  /** 已经画在对话流里的那条等待处理的请求：输入框上面不再放一张。 */
  claims: { subscribe: (fn: () => void) => () => void; getShown: () => string | null };
}

export const TranscriptOptionsContext = createContext<TranscriptOptions>({
  compact: false,
  rewind: true,
  fork: true,
  ReplyActions: null,
});

export function Transcript({
  thread,
  sessionKey,
  loading = false,
  onRetry,
}: {
  thread: ThreadState;
  sessionKey: string;
  /** 正在拉历史：还没内容时画骨架，不显示「新对话」。 */
  loading?: boolean;
  /** 最后一轮出错时的「重试」：把那一轮的用户消息再发一次。 */
  onRetry?: (text: string) => void;
}) {
  const store = useDockStore();
  const scrollRef = useRef<HTMLDivElement>(null);
  const contentRef = useRef<HTMLDivElement>(null);
  const moreRef = useRef<HTMLButtonElement>(null);
  const stick = useRef(true);
  /** 上一次滚动位置：分得清是往上翻（不再跟随）还是往下回（近底部重新跟随）。 */
  const lastTop = useRef(0);
  /** 「回到底部」的滚动动画；在滚的时候 onScroll 不判跟随（中途离底部远，会被当成用户往上翻）。 */
  const glide = useRef(0);
  /** 用户刚按过键 / 正按着指针：这时的往上滚才算用户在翻（翻页键、拖滚动条、选字拖出上沿）。 */
  const userUntil = useRef(0);
  const pointerHeld = useRef(false);
  useEffect(() => {
    const release = () => (pointerHeld.current = false);
    window.addEventListener("pointerup", release);
    window.addEventListener("pointercancel", release);
    return () => {
      window.removeEventListener("pointerup", release);
      window.removeEventListener("pointercancel", release);
    };
  }, []);
  const [atBottom, setAtBottom] = useState(true);
  const options = useContext(TranscriptOptionsContext);
  const linker = usePathLinker(options.filesThreadId ?? sessionKey);

  const unstick = () => {
    cancelAnimationFrame(glide.current);
    glide.current = 0;
    stick.current = false;
    setAtBottom(false);
  };

  // 只画最近的几轮：`from` 是画出来的第一轮的下标（`null` = 还没定，取最近 INITIAL_TURNS 轮）。
  // 定下来以后新来的轮次接在后面，不把上面正在看的挤掉；换会话从头来。
  const [win, setWin] = useState<{ key: string; from: number | null }>({ key: sessionKey, from: null });
  const total = thread.turns.length;
  const from = win.key === sessionKey ? win.from : null;
  const start = Math.max(0, Math.min(from ?? Infinity, total - INITIAL_TURNS));
  const setFrom = (n: number) => setWin({ key: sessionKey, from: n });
  /** 往前补轮次时记下的滚动位置：补完按高度差挪回去，看着的内容不跳。 */
  const restore = useRef<{ height: number; top: number } | null>(null);
  /** 消息导航跳到还没画出来的轮次：先补到那一轮，画好了再滚过去。 */
  const pendingJump = useRef<string | null>(null);
  /**
   * 刚点的展开 / 收起按钮（「用时」、工具卡、思考）：动画那一会儿按它对齐，点的东西不挪位置；
   * 贴着底部时也不为了追底部把它顶出视口——展开后不在底部了就不再跟。
   */
  const anchor = useRef<{ node: HTMLElement; top: number; until: number } | null>(null);
  const hasTurns = total > 0;

  // 换会话 / 记录第一次到：直接到底，不做平滑滚动。滚动区在记录到之前是骨架，不在 DOM 里。
  useLayoutEffect(() => {
    stick.current = true;
    setAtBottom(true);
    const el = scrollRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [sessionKey, hasTurns]);

  // 贴着底部时，内容怎么长（流式增量、代码高亮 / 图表异步画好、改动卡拉到、折叠动画）都跟到底；
  // 输入框变高、窗口变矮同理。ResizeObserver 在排版之后、绘制之前回调：不会先画一帧没到底的。
  // 直接定位不做平滑滚动：每次长一点就起一段动画会和用户的滚动抢位置，往上翻不动。
  useLayoutEffect(() => {
    const el = scrollRef.current;
    const content = contentRef.current;
    if (!el || !content) return;
    const ro = new ResizeObserver(() => {
      const a = anchor.current;
      if (a && a.node.isConnected && performance.now() < a.until) {
        const delta = a.node.getBoundingClientRect().top - a.top;
        if (Math.abs(delta) >= 1) el.scrollTop += delta;
        stick.current = el.scrollHeight - el.scrollTop - el.clientHeight <= 1;
        setAtBottom(stick.current);
        return;
      }
      if (stick.current && !glide.current) el.scrollTop = el.scrollHeight;
    });
    ro.observe(content);
    ro.observe(el);
    return () => ro.disconnect();
  }, [sessionKey, hasTurns]);
  useEffect(() => () => cancelAnimationFrame(glide.current), []);

  // 往前补了轮次：先按补之前的位置挪回去（WebKit 没有滚动锚定），有待跳的再跳。
  useLayoutEffect(() => {
    const el = scrollRef.current;
    const r = restore.current;
    restore.current = null;
    if (el && r && !stick.current) el.scrollTop = r.top + (el.scrollHeight - r.height);
    const jump = pendingJump.current;
    pendingJump.current = null;
    if (jump) toTurn(jump);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [start]);

  // 定下第一次画的范围：之后新来的轮次接在后面，不挤掉上面的。
  useLayoutEffect(() => {
    if (from === null && hasTurns) setFrom(start);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [from, hasTurns, start]);

  const showEarlier = (to: number) => {
    const el = scrollRef.current;
    if (!el || to >= start) return;
    restore.current = { height: el.scrollHeight, top: el.scrollTop };
    setFrom(Math.max(0, to));
  };

  // 翻到快到顶：补一批更早的。补完重新观察——还在范围里（内容不够高）就接着补。
  useEffect(() => {
    const el = scrollRef.current;
    const sentinel = moreRef.current;
    if (!el || !sentinel || start === 0) return;
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) showEarlier(start - MORE_TURNS);
      },
      { root: el, rootMargin: `${MORE_MARGIN_PX}px 0px 0px 0px` },
    );
    io.observe(sentinel);
    return () => io.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionKey, hasTurns, start]);

  const nav = useMemo(() => navEntries(thread.turns), [thread.turns]);
  // 分叉点：从这个会话分出去的会话，挂在它们分出的那一轮下面（按用户消息序号对到轮次）。
  const sessions = useApp().sessions;
  const forks = useMemo(() => {
    const out = new Map<string, SessionSummary[]>();
    for (const [turn, list] of forksByTurn(sessions, sessionKey)) {
      const at = turn === null ? undefined : nav[turn];
      if (at) out.set(at.turnId, list);
    }
    return out;
  }, [sessions, sessionKey, nav]);

  /**
   * 逐帧滚到 `target()`（每帧重算：内容还在长也能追上）。不用 scrollTo smooth：实测 WKWebView 里
   * 原生平滑滚动会被打断（页里有 MCP App 界面时点一下只挪几像素）。
   */
  const glideTo = (target: (el: HTMLDivElement) => number) => {
    const el = scrollRef.current;
    if (!el) return;
    cancelAnimationFrame(glide.current);
    const from = el.scrollTop;
    const t0 = performance.now();
    const step = (now: number) => {
      const k = Math.min(1, (now - t0) / GLIDE_MS);
      el.scrollTop = from + (target(el) - from) * (1 - (1 - k) ** 3);
      if (k < 1) {
        glide.current = requestAnimationFrame(step);
      } else {
        glide.current = 0;
        const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
        stick.current = gap <= 1;
        setAtBottom(stick.current);
      }
    };
    glide.current = requestAnimationFrame(step);
  };

  const toBottom = () => {
    stick.current = true;
    glideTo((el) => el.scrollHeight - el.clientHeight);
  };

  // 消息导航：滚到那一轮的顶上，不再跟随底部。还没画出来的（在补的范围外）先补到它再跳。
  function toTurn(turnId: string) {
    const index = thread.turns.findIndex((t) => t.id === turnId);
    if (index >= 0 && index < start) {
      stick.current = false;
      setAtBottom(false);
      pendingJump.current = turnId;
      showEarlier(index);
      return;
    }
    const node = scrollRef.current?.querySelector<HTMLElement>(`[${NAV_ATTR}="${CSS.escape(turnId)}"]`);
    if (!node) return;
    stick.current = false;
    setAtBottom(false);
    glideTo((el) => {
      const top = el.scrollTop + node.getBoundingClientRect().top - el.getBoundingClientRect().top - JUMP_GAP;
      return Math.max(0, Math.min(top, el.scrollHeight - el.clientHeight));
    });
  }

  // 来源链接 / 分叉标记点过来的：载入到那一轮后滚过去（只滚一次）。
  useEffect(() => {
    const want = store.peekJump(sessionKey);
    if (want === null || nav.length <= want) return;
    store.takeJump(sessionKey);
    const id = nav[want].turnId;
    requestAnimationFrame(() => toTurn(id));
    // toTurn 每次渲染都是新的，只在会话 / 轮次变了时试。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [sessionKey, nav]);

  if (thread.turns.length === 0 && loading) return <LoadingSkeleton key={sessionKey} />;
  if (thread.turns.length === 0) {
    return (
      <div key={sessionKey} className="enter-fade flex flex-1 flex-col items-center justify-center gap-2 text-ink-4">
        <div className="text-[15px] font-semibold text-ink-2">新对话</div>
        <div className="text-xs">在下面输入任务，Dock 会在这个项目的目录里开始工作。</div>
      </div>
    );
  }

  let prevAt: number | undefined;
  return (
    // flex-1：输入框固定在会话区底部，内容短时空白留在对话流下面（不再像 wonder-ui 的
    // ComposerFloating 那样跟着内容浮起来）。basis 是 0 也是为了不挤输入区：basis 按内容高度算时，
    // flex 按「shrink × basis」分摊超出的高度，对话越长输入区被压得越狠（输入区自 #296 起能被压矮）。
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollRef}
        // 换会话重挂滚动区（进场动效、滚动位置）。和下面的 TurnNav 是兄弟：key 要带前缀，不能都用
        // sessionKey——兄弟 key 重复时 React 换会话删不掉旧节点，旧对话一层层叠在新对话上（残影）。
        key={`scroll:${sessionKey}`}
        // 往上滚一下就不再跟随（触控板一次只滚几像素，等离底部 STICK_PX 才放手会被下个增量拽回去）；
        // 到底了、或往下滚回离底部 STICK_PX 以内，重新跟随。
        onWheel={(e) => {
          if (e.deltaY < 0 && e.currentTarget.scrollTop > 0) unstick();
        }}
        // 只有用户自己往上翻才放手（滚轮见上；拖滚动条、选字拖出上沿看 pointerHeld，翻页键看 userUntil）。
        // 内容变化引起的滚动不算：滚动事件是异步派发的，跟到底那一下派到这里时内容可能又长了 /
        // 折叠动画正收着，按当时的距离算会误判成「用户离开了底部」，之后就不再跟了。
        onPointerDown={() => (pointerHeld.current = true)}
        onClickCapture={(e) => {
          // 只认展开 / 收起的按钮（带旋转箭头 rotate-open：用时、工具卡、思考…）；复制这类按钮
          // 不改高度，照常跟到底。
          const button = (e.target as HTMLElement).closest("button");
          if (!button?.querySelector(".rotate-open")) return;
          anchor.current = { node: button, top: button.getBoundingClientRect().top, until: performance.now() + ANCHOR_MS };
        }}
        onKeyDown={() => (userUntil.current = performance.now() + 600)}
        inert={!!options.stage?.Cover}
        onScroll={(e) => {
          const el = e.currentTarget;
          const gap = el.scrollHeight - el.scrollTop - el.clientHeight;
          const up = el.scrollTop < lastTop.current;
          lastTop.current = el.scrollTop;
          if (glide.current) return;
          if (up && gap > 1 && (pointerHeld.current || performance.now() < userUntil.current)) stick.current = false;
          else if (gap <= 1 || (!up && gap < STICK_PX)) stick.current = true;
          setAtBottom(stick.current);
        }}
        // 底边渐隐：内容滚到输入框边上时淡出，「回到底部」不压在字上（贴底时那一截是 pb-6 的留白）。
        className={`thin-scroll enter-fade flex min-h-0 shrink flex-col overflow-y-auto pb-6 pt-4 select-text [overflow-anchor:none] [mask-image:linear-gradient(to_bottom,black_calc(100%-24px),transparent)] ${
          options.compact ? "px-4 [--chat-text:14px]" : options.stage ? "overflow-x-hidden" : "px-8"
        } ${options.stage?.Cover ? "opacity-0" : ""}`}
      >
        <div
          ref={contentRef}
          data-od-content={options.stage ? "" : undefined}
          style={options.stage?.column}
          className={`flex flex-col gap-8 ${options.stage ? "relative shrink-0" : `mx-auto w-full ${READING_WIDTH}`}`}
        >
          {start > 0 && (
            // 更早的轮次：翻到附近自动补（IntersectionObserver 看的就是这一行），也能点。
            <button
              ref={moreRef}
              type="button"
              onClick={() => showEarlier(start - MORE_TURNS)}
              className="motion-colors self-center rounded-full px-3 py-1 text-[12.5px] text-ink-4 hover:bg-hover hover:text-ink-2"
            >
              更早的 {start} 轮对话
            </button>
          )}
          <ThreadIdContext.Provider value={sessionKey}>
            <PathLinkContext.Provider value={linker}>
              {thread.turns.slice(start).map((turn, k) => {
                  const i = start + k;
                  const at = firstUser(turn)?.at;
                  const showDate = !!at && (prevAt === undefined || at - prevAt > DATE_GAP_MS);
                  if (at) prevAt = at;
                  const last = i === thread.turns.length - 1;
                  return (
                    <TurnView
                      key={turn.id}
                      turn={turn}
                      showDate={showDate}
                      last={last}
                      onRetry={last ? onRetry : undefined}
                      compacting={last && thread.compaction?.status === "running"}
                      retryStatus={last ? thread.retryStatus : null}
                      forks={forks.get(turn.id)}
                    />
                  );
                })}
              {thread.compaction && thread.compaction.status !== "completed" && (
                <CompactionCard progress={thread.compaction} onRetry={() => store.compact(sessionKey)} />
              )}
              {options.stage && (
                <>
                  {/* 在跑的时候底下留一截：正在做的那一行停在中间偏下，右边的卡也有地方展开。 */}
                  <div aria-hidden className="od-tail" data-running={thread.turns[total - 1].status === "running"} />
                  <options.stage.Layer thread={thread} threadId={sessionKey} />
                </>
              )}
            </PathLinkContext.Provider>
          </ThreadIdContext.Provider>
        </div>
      </div>
      <button
        type="button"
        title="回到底部"
        aria-label="回到底部"
        onClick={toBottom}
        tabIndex={atBottom ? -1 : 0}
        className={`glass-popover absolute bottom-3 left-1/2 flex size-9 -translate-x-1/2 items-center justify-center rounded-full border border-line-strong bg-white text-ink-2 shadow-[0px_4px_14px_rgba(0,0,0,0.1)] transition-[opacity,transform] duration-[var(--dur-base)] ease-[var(--ease-out)] hover:bg-hover ${
          atBottom || options.stage?.Cover ? "pointer-events-none translate-y-2 opacity-0" : "translate-y-0 opacity-100"
        }`}
      >
        <ArrowDown size={17} />
      </button>
      {!options.compact && !options.stage?.Cover && (
        <TurnNav
          key={`nav:${sessionKey}`}
          entries={nav}
          scrollRef={scrollRef}
          onJump={toTurn}
          formatTime={(ms) => formatDate(ms, false)}
        />
      )}
      {options.stage?.Cover && (
        <PathLinkContext.Provider value={linker}>
          <options.stage.Cover thread={thread} threadId={sessionKey} />
        </PathLinkContext.Provider>
      )}
    </div>
  );
}

function firstUser(turn: Turn): UserItem | undefined {
  return turn.items.find((i): i is UserItem => i.kind === "user");
}

const END_NOTE: Record<string, string> = { cancelled: " · 已停止", failed: " · 出错" };

/** 轮次没变就不重渲染（dock-core 保证没变的轮次是同一个引用）。 */
const TurnView = memo(function TurnView({
  turn,
  showDate,
  last,
  onRetry,
  compacting = false,
  retryStatus = null,
  forks,
}: {
  turn: Turn;
  /** 从这一轮分出去的会话（分叉点标记）。 */
  forks?: SessionSummary[];
  showDate: boolean;
  /** 最后一轮：还没有输出时撤回不用确认（像刚发出去就停了那种）。 */
  last: boolean;
  onRetry?: (text: string) => void;
  /** 这一轮在等压缩跑完：压缩卡在对话流末尾说进展，这里不再挂「正在思考」。 */
  compacting?: boolean;
  /** 当前仅内存瞬态的重试/自愈恢复提示文案。 */
  retryStatus?: string | null;
}) {
  const [open, setOpen] = useState(false);
  // 功能认领产物（isArtifact）要等它的数据到：数据变了重算哪些不折进过程。
  useToolCardRevision();
  const done = turn.status !== "running";
  // 折起来的过程没看过就不挂：长会话每轮几十张工具卡、思考块，打开会话时全挂上要卡好一会儿。
  // 看着它跑过（跑完收起有动画）或点开过一次就一直挂着，收起时才有折叠动画。
  const [processMounted, setProcessMounted] = useState(!done);
  if (!processMounted && (!done || open)) setProcessMounted(true);
  const { ReplyActions, stage } = useContext(TranscriptOptionsContext);
  const threadId = useContext(ThreadIdContext);
  // 模型还在写参数的调用：换了画法的那边边写边画，接在最后（id 就是之后真正那条的，不会重挂）。
  const writing = useWritingItems(stage && last && !done ? threadId : null);
  const items = writing.length ? [...turn.items, ...writing.filter((w) => !turn.items.some((i) => i.id === w.id))] : turn.items;
  const users = items.filter((i): i is UserItem => i.kind === "user");
  // 侧边聊天写进来的笔记不是这一轮的工作：单独排在回复后面，不参与「哪段是回复」的判断
  // （一轮结束后才写进来的笔记落在末尾，算进去会把回复整段折进过程里）。
  // 子代理发来的话是这一轮收到的消息（信箱续跑的那一轮就是它开的）：和用户消息一样排在
  // 最上面，不随过程折起来。
  // 同组组员之间直接发的话（带 to）不是发给这一页的：主会话的模型看不到它，它也不开轮。
  // 和侧聊笔记一样按到达顺序排在回复后面——主会话闲着时到的，就挂在最近那一轮的末尾。
  const isTeamMessage = (i: TurnItem) => i.kind === "agentMessage" && i.to !== null;
  const incoming = items.filter((i) => i.kind === "agentMessage" && !isTeamMessage(i));
  const all = items.filter(
    (i) => i.kind !== "user" && (i.kind !== "agentMessage" || isTeamMessage(i)) && !isPending(i),
  );
  const notes = all.filter((i) => i.kind === "sideNote" || isTeamMessage(i));
  const work = all.filter((i) => i.kind !== "sideNote" && !isTeamMessage(i));
  // 回复之后才追加的系统提醒（升格时的角色叠加、下一轮用的背景）也不参与「哪段是回复」：
  // 单独拿出来，不然整段回复会被折进过程。跑完后收进「用时」里；1D 舞台照旧排在回复后面。
  let trailing: TurnItem[] = [];
  let afterReply = work.length;
  while (afterReply > 0 && work[afterReply - 1].kind === "systemReminder") afterReply--;
  if (afterReply < work.length && work.slice(0, afterReply).some((i) => i.kind === "text")) {
    trailing = work.splice(afterReply);
    if (stage || !done) {
      notes.unshift(...trailing);
      trailing = [];
    }
  }
  // 过程 = 到最后一条非文字为止；之后的助手文字是这轮的回复，始终露出来。
  let cut = work.length;
  while (cut > 0 && work[cut - 1].kind === "text") cut--;
  // 产物（功能认领的，比如 MCP App 的界面）、压缩标记是上下文的分界、子代理可能还在后台跑，
  // 都不随过程折起来：轮次结束后挪到折叠区外面。
  // 别的产物（工作流卡、预设草稿卡）跑着时留在调用发生的位置，结束后才挪出折叠区。
  // 只有声明了 keepMounted 的（MCP App 的界面，里面是 iframe）跑着的时候也在折叠区外面：
  // 一轮结束时从折叠区挪出来会换一棵 React 子树，iframe 卸了重挂——界面状态全丢，加载时
  // 发消息的 App 还会再发一遍。
  const isFeatureArtifact = (i: TurnItem) =>
    i.kind === "tool" && toolCardFeatures().some((f) => f.isArtifact?.(i.name, i.arguments));
  const isPinned = (i: TurnItem) =>
    i.kind === "tool" && toolCardFeatures().some((f) => f.keepMounted && f.isArtifact?.(i.name, i.arguments));
  const isOutcome = (i: TurnItem) =>
    isFeatureArtifact(i) ||
    i.kind === "compaction" ||
    isSubagentCall(i) ||
    // 主代理发给子代理的话是对话，不是过程：一轮结束后也露在外面。
    isAgentSend(i);
  const process = [...work.slice(0, cut).filter((i) => !isPinned(i) && (!done || !isOutcome(i))), ...trailing];
  const artifacts = work.slice(0, cut).filter((i) => (done ? isOutcome(i) : isPinned(i)));
  // 空闲时手动压缩单独成一轮，里面只有压缩标记（或一张侧边聊天笔记）：不配「用时」行。
  const onlyCompaction = users.length === 0 && all.length > 0 && work.every((i) => i.kind === "compaction");
  const reply = work.slice(cut);
  const turnFooters = useTurnFooters();
  const replyText = reply
    .map((i) => (i.kind === "text" ? i.text : ""))
    .join("")
    .trim();
  const at = users[0]?.at;
  const retryText = users
    .map((u) => u.text)
    .join("\n\n")
    .trim();
  const tail = items[items.length - 1];
  const liveText = turn.status === "running" && tail?.kind === "text" ? tail.id : null;
  // 等的那条没变就给同一个对象：每个条目都订阅它，流式时不能跟着整段重画。
  const wait = turn.status === "running" ? waitingTool(turn.items) : null;
  const waiting = useMemo(() => (wait ? { id: wait.id, label: wait.label } : null), [wait?.id, wait?.label]);

  return (
    <LiveTextContext.Provider value={liveText}>
      <div className="group/turn flex shrink-0 flex-col gap-3" {...(users.length > 0 ? { [NAV_ATTR]: turn.id } : {})}>
        {showDate && at && (
          <div className="enter-fade pb-1 pt-3 text-center text-[13px] text-ink-4">{formatDate(at, true)}</div>
        )}
        {users.map((u) => (
          <UserBubble key={u.id} item={u} turnId={turn.id} confirmRewind={!last || work.length > 0} />
        ))}
        <Items items={incoming} />
        {done && turn.endedAt && !onlyCompaction && (
          <div className="relative flex flex-col">
            <button
              type="button"
              disabled={process.length === 0}
              onClick={() => setOpen((o) => !o)}
              className="enter-fade group flex items-center gap-1 border-b border-line pb-2 pt-1 text-left text-[14px] text-ink-4 enabled:hover:text-ink-2"
            >
              用时 {formatElapsed(turn.endedAt - turn.startedAt)}
              {turn.steered ? <span> · 收到插话，接着往下</span> : END_NOTE[turn.status] && <span>{END_NOTE[turn.status]}</span>}
              {process.length > 0 && <ChevronRight size={15} className="rotate-open" data-open={open} />}
            </button>
            {stage && work.some((i) => i.kind === "tool" || i.kind === "reasoning") && (
              <div className="absolute right-0 top-0">
                <stage.Replay turn={turn} />
              </div>
            )}
          </div>
        )}
        {process.length > 0 && (
          <div className="fold" data-open={!done || open} aria-hidden={done && !open}>
            <div>
              <div className="flex flex-col gap-2 pb-1">
                {processMounted && (
                  <WaitingToolContext.Provider value={waiting}>
                    <Items items={process} />
                  </WaitingToolContext.Provider>
                )}
              </div>
            </div>
          </div>
        )}
        <Items items={artifacts} />
        {stage ? (
          <stage.Reply turn={turn} threadId={threadId}>
            <Items items={reply} />
          </stage.Reply>
        ) : (
          <Items items={reply} />
        )}
        {/* 功能登记的轮次脚注（这一轮改了哪些文件），见 features/registry.ts。 */}
        {done && turnFooters.map((Footer, i) => <Footer key={i} threadId={threadId} turnId={turn.id} />)}
        {done && ReplyActions && replyText && <ReplyActions text={replyText} />}
        {done && users.length > 0 && <ForkHere turnId={turn.id} />}
        {forks && forks.length > 0 && <ForkMarks forks={forks} />}
        <Items items={notes} />
        {/* 只有交互在等用户的那一轮不算「在跑」：模型停着等回答，不该显示成正在思考。 */}
        {turn.status === "running" &&
          turnHasActivity(turn) &&
          !compacting &&
          (Boolean(retryStatus) || (writing.length === 0 && waitingForModel(turn))) && (
            <div className="enter-fade flex h-7 items-center text-[14px]">
              <span className="shimmer-text">{retryStatus || "正在思考"}</span>
            </div>
          )}
        {turn.status === "failed" && (
          // 设计：doxa 的 Turn Error Box。「重试」只给最后一轮，重发这一轮的用户消息。
          <div className="enter-up flex flex-col gap-2 rounded-[10px] border border-[#fecaca] bg-[#fef2f2] p-3.5 shadow-sm">
            <div className="flex items-center justify-between gap-2">
              <span className="flex items-center gap-2 text-xs font-semibold text-[#c0392b]">
                <AlertCircle size={16} className="shrink-0 text-[#ff3b30]" />
                这一轮出错了
              </span>
              {onRetry && retryText && (
                <button
                  type="button"
                  title="把这一轮的消息再发一次"
                  onClick={() => onRetry(retryText)}
                  className="motion-colors flex h-6 shrink-0 items-center rounded-md border border-[#fecaca] bg-white px-2.5 text-[11px] font-medium text-[#c0392b] shadow-sm hover:bg-[#fff5f5] active:scale-[0.97]"
                >
                  重试
                </button>
              )}
            </div>
            <div className="min-w-0 whitespace-pre-wrap break-words text-xs leading-relaxed text-[#c0392b]">
              {turn.error || "Dock 没给原因。"}
            </div>
          </div>
        )}
        {turn.status === "completed" && work.length === 0 && notes.length === 0 && incoming.length === 0 && (
          <div className="enter-fade text-[13px] text-ink-4">这一轮没有回复。</div>
        )}
      </div>
    </LiveTextContext.Provider>
  );
});

/** 分叉点：「从这里分出了 N 个会话」，点名字打开那个会话。 */
function ForkMarks({ forks }: { forks: SessionSummary[] }) {
  const store = useDockStore();
  return (
    <div className="enter-fade flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[12px] text-ink-4">
      <GitBranch size={13} className="shrink-0" />
      <span>从这里分出了 {forks.length} 个会话：</span>
      {forks.map((f, i) => (
        <span key={f.id} className="flex items-center gap-1.5">
          {i > 0 && <span className="text-ink-5">·</span>}
          <button
            type="button"
            title="打开这个会话"
            onClick={() => store.openSession(f.id)}
            className="motion-colors max-w-[220px] truncate rounded px-1 font-medium text-ink-3 hover:bg-hover hover:text-accent"
          >
            {f.title || "新对话"}
          </button>
        </span>
      ))}
    </div>
  );
}

/**
 * 这一轮在跑、眼下却没东西在动：刚发出去还没回、工具跑完了等模型下一步、交互答完了。
 * 这时候在底部挂一行「正在思考」。正文在流、思考在流、工具在跑、在等你回答时不挂。
 */
function waitingForModel(turn: Turn): boolean {
  const last = turn.items[turn.items.length - 1];
  if (!last || last.kind === "user") return true;
  // 末尾那条不一定是在跑的那条：并行的几个有先后，批准过的命令后面还跟着一条批准记录。
  if (turn.items.some((i) => i.kind === "tool" && i.status === "running")) return false;
  if (last.kind === "text" || last.kind === "reasoning") return false;
  return !isPending(last);
}

/** 还在等用户的交互不进时间线，由会话区底部的交互卡处理（见 Pending.tsx）。 */
function isPending(item: TurnItem): boolean {
  switch (item.kind) {
    case "permission":
      return item.decision === null;
    case "question":
    case "elicit":
      return !item.resolved;
    default:
      return false;
  }
}

/** 网关给带图的消息正文前面加了「[Image #1] [Image #2] 」，气泡里有图了就不再显示这串。 */
function bubbleText(item: UserItem): string {
  if (item.attachments.length === 0) return item.text;
  return stripImageChips(item.text);
}

function UserBubble({ item, turnId, confirmRewind }: { item: UserItem; turnId: string; confirmRewind: boolean }) {
  const store = useDockStore();
  const threadId = useContext(ThreadIdContext);
  const [copied, setCopied] = useState(false);
  // 撤回：确认框开着 / 正在撤 / 撤失败的原因（几秒后消失）。
  const [asking, setAsking] = useState(false);
  const [rewinding, setRewinding] = useState(false);
  const [rewindError, setRewindError] = useState<string | null>(null);
  // 只有 Dock 投影出来的轮次能撤（`t1`、`t2`…）；本地刚发、还没回执的不行。
  const { rewind: rewindable, stage } = useContext(TranscriptOptionsContext);
  // 刚发出去的：换了画法的那边从输入框飞上来（翻历史翻出来的不飞）。
  const [sent] = useState(() => !!stage && item.at > 0 && Date.now() - item.at < 2500);
  const canRewind = rewindable && /^t\d+$/.test(turnId);
  const rewind = async () => {
    setAsking(false);
    setRewinding(true);
    const error = await store.rewind(threadId, turnId);
    setRewinding(false);
    if (error) {
      setRewindError(error);
      window.setTimeout(() => setRewindError(null), 4000);
    }
  };
  const [viewing, setViewing] = useState<number | null>(null);
  const text = bubbleText(item);
  const urls = item.attachments.length ? store.imagePreviews(threadId, item.id) : null;
  // 本地预览没有的（刷新 / 重开 / 换机器），按内容摘要向 Dock 要像素。
  const [fetched, setFetched] = useState<Record<number, string>>({});
  useEffect(() => {
    if (!item.attachments.length) return;
    let alive = true;
    item.attachments.forEach((a, i) => {
      if (urls?.[i] || !a.digest) return;
      void fetchUserImage(threadId, a.digest).then((url) => {
        if (alive && url) setFetched((prev) => (prev[i] === url ? prev : { ...prev, [i]: url }));
      });
    });
    return () => {
      alive = false;
    };
  }, [threadId, item.id, item.attachments, urls]);
  // 设置 › 外观 › 显示消息时间戳：时间常驻；关着时悬停才出现。
  const showTime = usePrefs().timestamps;
  const copy = () => {
    void navigator.clipboard.writeText(text).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1200);
    });
  };
  return (
    <div className={`${sent ? "od-sent" : "enter-up"} group flex flex-col items-end gap-1.5 pl-[18%]`}>
      {/* 靠右的列里气泡按内容收缩：长串无断点（base64、URL）要能在任意处折行，否则气泡撑出左边界。 */}
      <div className="glass-bubble flex max-w-full flex-col gap-2.5 rounded-[20px] bg-[#f3f3f5] px-4 py-2.5">
        {item.attachments.length > 0 && (
          // 设计：wonder-ui/chat/Images（boor）。本窗口发的有预览；历史里的图 Dock 不回像素，只画尺寸。
          <div className="flex flex-wrap justify-end gap-2 pt-1">
            {item.attachments.map((a, i) => {
              const url = urls?.[i] ?? fetched[i];
              return url ? (
                <button
                  key={i}
                  type="button"
                  title={describeImage(a)}
                  onClick={() => setViewing(i)}
                  className="h-[86px] w-[140px] overflow-hidden rounded-md border border-line-strong bg-fill"
                >
                  <img src={url} alt="" className="size-full object-cover" />
                </button>
              ) : (
                <div
                  key={i}
                  title={`${describeImage(a)}（原图取不到了）`}
                  className="flex h-[86px] w-[140px] flex-col items-center justify-center gap-1 rounded-md border border-line-strong bg-[#e8e8ec] text-ink-4"
                >
                  <ImageIcon size={20} strokeWidth={1.5} />
                  <span className="text-[10.5px]">
                    {a.width}×{a.height}
                  </span>
                </div>
              );
            })}
          </div>
        )}
        {text && <BubbleText text={text} />}
      </div>
      {viewing !== null && (urls?.[viewing] ?? fetched[viewing]) && (
        <ImageViewer
          url={urls?.[viewing] ?? fetched[viewing]}
          caption={describeImage(item.attachments[viewing])}
          onClose={() => setViewing(null)}
        />
      )}
      <div className="flex h-6 items-center gap-1 pr-1 text-[12.5px] text-ink-4">
        {item.steered && (
          <span
            title="一轮进行中发的，在步骤边界并进了那一轮"
            className="mr-1 flex items-center gap-0.5 text-[11.5px] text-accent"
          >
            <CornerDownRight size={12} />
            插话
          </span>
        )}
        {item.at > 0 && (
          <span
            className={`mr-1 transition-opacity duration-[var(--dur-base)] ${showTime ? "" : "opacity-0 group-hover:opacity-100"}`}
          >
            {formatDate(item.at, false)}
          </span>
        )}
        <button
          type="button"
          title="复制"
          onClick={copy}
          className="motion-colors flex size-6 items-center justify-center rounded-md opacity-0 transition-opacity duration-[var(--dur-base)] hover:bg-hover hover:text-ink-2 group-hover:opacity-100"
        >
          {copied ? <Check size={14} className="pop-in text-[#34c759]" /> : <Copy size={14} />}
        </button>
        {text.trim() && (
          <button
            type="button"
            title="把这句话立成目标，一直做到完成"
            onClick={() => void store.setGoalFrom(threadId, text.trim())}
            className="motion-colors flex h-6 items-center gap-1 rounded-md px-1.5 opacity-0 transition-opacity duration-[var(--dur-base)] hover:bg-hover hover:text-ink-2 group-hover:opacity-100"
          >
            <Goal size={14} />
            设为目标
          </button>
        )}
        {canRewind && (
          <button
            type="button"
            title="撤回这条：它和之后的对话删掉，正文放回输入框改了再发"
            disabled={rewinding}
            onClick={() => (confirmRewind ? setAsking(true) : void rewind())}
            className={`motion-colors flex h-6 items-center gap-1 rounded-md px-1.5 transition-opacity duration-[var(--dur-base)] hover:bg-hover hover:text-ink-2 group-hover:opacity-100 ${
              rewinding ? "opacity-100" : "opacity-0"
            }`}
          >
            {rewinding ? <LoaderCircle size={14} className="animate-spin" /> : <Undo2 size={14} />}
            撤回
          </button>
        )}
      </div>
      {rewindError && <div className="enter-fade pr-1 text-[12px] text-[#ff3b30]">撤回失败：{rewindError}</div>}
      {/* 挂到 body 上：气泡带进场动画（transform），fixed 遮罩会被它圈在气泡里。 */}
      {asking &&
        createPortal(
          <RewindConfirm onConfirm={() => void rewind()} onCancel={() => setAsking(false)} />,
          document.body,
        )}
    </div>
  );
}

/**
 * 一轮结束处的「从这里分叉」（悬停这一轮才出现）：开一份新会话，带着到这一轮为止的上下文，
 * 切过去接着聊；这个会话不动。只有 Dock 投影出来的轮次能分叉（`t1`、`t2`…）。
 */
function ForkHere({ turnId }: { turnId: string }) {
  const store = useDockStore();
  const threadId = useContext(ThreadIdContext);
  const { fork: forkable } = useContext(TranscriptOptionsContext);
  const [forking, setForking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (!forkable || !/^t\d+$/.test(turnId)) return null;
  const fork = async () => {
    setForking(true);
    const failed = await store.fork(threadId, turnId);
    setForking(false);
    if (failed) {
      setError(failed);
      window.setTimeout(() => setError(null), 4000);
    }
  };
  return (
    <div className="-mt-1 flex flex-col items-start gap-1">
      <button
        type="button"
        title="开一份新会话，带着到这一轮为止的上下文接着聊；这个会话不动"
        disabled={forking}
        onClick={() => void fork()}
        className={`motion-colors flex h-6 items-center gap-1 rounded-md px-1.5 text-[12.5px] text-ink-4 transition-opacity duration-[var(--dur-base)] hover:bg-hover hover:text-ink-2 group-hover/turn:opacity-100 ${
          forking || error ? "opacity-100" : "opacity-0"
        }`}
      >
        {forking ? <LoaderCircle size={14} className="animate-spin" /> : <GitBranch size={14} />}
        从这里分叉
      </button>
      {error && <div className="enter-fade pl-1.5 text-[12px] text-[#ff3b30]">分叉失败：{error}</div>}
    </div>
  );
}

/** 气泡正文：超过 BUBBLE_LINES 行先折起，底下「展开全部」。 */
function BubbleText({ text }: { text: string }) {
  const ref = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [long, setLong] = useState(false);
  useLayoutEffect(() => {
    const el = ref.current;
    if (el && !open) setLong(el.scrollHeight > el.clientHeight + 1);
  }, [text, open]);
  return (
    <div className="flex flex-col items-start gap-1">
      <div
        ref={ref}
        style={open ? undefined : { WebkitLineClamp: BUBBLE_LINES }}
        className={`font-chat whitespace-pre-wrap wrap-anywhere text-[length:var(--chat-text,15px)] leading-[1.65] text-ink ${
          open ? "" : "line-clamp-(--clamp) overflow-hidden [display:-webkit-box] [-webkit-box-orient:vertical]"
        }`}
      >
        {text}
      </div>
      {(long || open) && (
        <button
          type="button"
          onClick={() => setOpen((o) => !o)}
          className="motion-colors text-[13px] text-accent hover:underline"
        >
          {open ? "收起" : "展开全部"}
        </button>
      )}
    </div>
  );
}

const WEEK = "日一二三四五六";

/** 分隔行 `8月20日周四 21:52`；气泡下 `8月20日 21:52`，今天只写时间。 */
function formatDate(ms: number, divider: boolean): string {
  const d = new Date(ms);
  const time = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  if (sameDay && !divider) return time;
  const year = d.getFullYear() === now.getFullYear() ? "" : `${d.getFullYear()}年`;
  const day = `${year}${d.getMonth() + 1}月${d.getDate()}日`;
  return divider ? `${sameDay ? "今天" : day}${sameDay ? "" : `周${WEEK[d.getDay()]}`} ${time}` : `${day} ${time}`;
}

const PERMISSION_TEXT: Record<string, string> = { approve: "已允许", deny: "已拒绝", cancelled: "未处理，本轮已结束" };

/** 按顺序画条目；挨着的几个子代理调用（一步里并行派的）合成一张组卡。 */
function Items({ items }: { items: TurnItem[] }) {
  const threadId = useContext(ThreadIdContext);
  const { stage } = useContext(TranscriptOptionsContext);
  const out: ReactNode[] = [];
  for (let i = 0; i < items.length; i++) {
    const item = items[i];
    // 连着来的几条提醒并成一行：那是给模型看的，不占正文的地方；想看再点开。
    if (item.kind === "systemReminder") {
      const check = parseCodeCheck(item.text);
      if (check) {
        out.push(<CodeCheckRow key={item.id} check={check} threadId={threadId} />);
        continue;
      }
      const run = [item];
      for (let next = items[i + 1]; next?.kind === "systemReminder" && !parseCodeCheck(next.text); next = items[i + 1]) {
        run.push(next);
        i++;
      }
      out.push(<SystemReminderRow key={item.id} items={run} />);
      continue;
    }
    if (stage || !isSubagentCall(item)) {
      out.push(<Item key={item.id} item={item} />);
      continue;
    }
    const run = [item];
    while (i + 1 < items.length && isSubagentCall(items[i + 1])) run.push(items[++i] as typeof item);
    out.push(
      run.length > 1 ? (
        <SubagentGroup key={item.id} items={run} threadId={threadId} />
      ) : (
        <SubagentCard key={item.id} item={item} threadId={threadId} />
      ),
    );
  }
  return <>{out}</>;
}

/**
 * 一条。按条目引用 memo：dock-core 没变的条目是同一个对象，流式时在跑的那一轮只重画
 * 在变的那一条（长的一轮几十上百张工具卡，每个增量全重画会占满主线程）。
 */
const Item = memo(function Item({ item }: { item: TurnItem }) {
  const threadId = useContext(ThreadIdContext);
  const liveText = useContext(LiveTextContext);
  const waiting = useContext(WaitingToolContext);
  const { stage } = useContext(TranscriptOptionsContext);
  switch (item.kind) {
    case "user":
      return null;
    case "text": {
      const live = item.id === liveText;
      const text = <Markdown text={item.text} live={live} />;
      return (
        <div className="enter-up shrink-0">
          {stage ? (
            <stage.Text item={item} live={live}>
              {text}
            </stage.Text>
          ) : (
            text
          )}
        </div>
      );
    }
    case "reasoning":
      return stage ? <stage.Reasoning item={item} /> : <Reasoning item={item} />;
    case "tool": {
      if (isAgentSend(item)) return <SendMessageItem item={item} />;
      if (stage) return <stage.Tool item={item} threadId={threadId} />;
      return (
        <ToolCard
          tool={item.name}
          args={item.arguments}
          output={item.output}
          status={item.status}
          startedAt={item.startedAt}
          endedAt={item.endedAt}
          initialOpen={prefs.get().expandTools}
          threadId={threadId}
          itemId={item.id}
          images={item.images}
          approval={item.approval}
          waiting={waiting?.id === item.id ? waiting.label : undefined}
        />
      );
    }
    case "permission":
      // 舞台上批准盖了章、拒绝写在那一行上：只留「以后都是」和子代理要的这两种记录。
      if (stage && !item.always && !item.agentId) return null;
      return (
        <Note icon={item.decision === "approve" ? CircleCheck : CircleSlash}>
          {PERMISSION_TEXT[item.decision ?? ""]}
          {trustPrompt(item.toolName, item.summary) ? (
            // 首行就是一句话：「使用项目配置 /…/config.toml」。
            <span title={item.summary}> {permissionParts(item.summary).main}</span>
          ) : (
            <>
              {item.always && "（以后都是）"} {item.toolName}
              {!stage && item.summary && <PermissionRecord summary={item.summary} />}
            </>
          )}
        </Note>
      );
    case "question":
      return <Note icon={CircleCheck}>已回答提问：{item.questions.map((q) => q.question).join(" / ")}</Note>;
    case "elicit":
      return <Note icon={CircleCheck}>已处理 {item.server} 的请求</Note>;
    case "sideNote":
      return <SideNoteCard text={item.text} at={item.at} />;
    case "agentMessage":
      return <AgentMessageItem item={item} />;
    case "systemReminder":
      return <SystemReminderRow items={[item]} />;
    case "compaction":
      // 设计：wonder-ui/chat/FeedCompressedNote（his.grow）+ FeedCompaction 的完成格。
      // 前后占用、用时只有实时看着压完才有。
      return (
        <div className="enter-fade flex min-w-0 shrink-0 items-center gap-1.5 text-[11.5px] text-[#8e8e93]">
          <CircleCheck size={12} className="shrink-0" />
          <span className="min-w-0 truncate">
            {item.trigger === "auto" ? "上下文已自动压缩" : "上下文已压缩"}
            {item.beforeTokens !== null && item.afterTokens !== null && (
              <span className="tabular-nums">
                {" · "}
                {formatTokens(item.beforeTokens)} → {formatTokens(item.afterTokens)}
                {item.elapsedMs !== null && ` · ${formatSeconds(item.elapsedMs)}`}
              </span>
            )}
          </span>
        </div>
      );
  }
});

/** 主代理用 `send_message` 发给子代理的话。 */
function isAgentSend(item: TurnItem): boolean {
  return item.kind === "tool" && item.name === "send_message" && typeof item.arguments.message === "string";
}

function SendMessageItem({ item }: { item: Extract<TurnItem, { kind: "tool" }> }) {
  const store = useDockStore();
  const threadId = useContext(ThreadIdContext);
  const subagents = useSubagents(threadId);
  const agentId = typeof item.arguments.agent_id === "string" ? item.arguments.agent_id : "";
  // 没送到：工具报错（「Error: …」/ 失败状态）。送到的回执是英文的 delivered / accepted。
  const failed = item.status === "failed" || /^Error\b/.test(item.output) ? item.output.replace(/^Error:\s*/, "") : undefined;
  return (
    <AgentBubble
      from={MAIN_HANDLE}
      to={agentId ? handleOf(subagents, agentId) : "?"}
      text={String(item.arguments.message)}
      outgoing
      failed={failed || undefined}
      onOpen={agentId ? () => store.openSubagent(threadId, agentId) : undefined}
    />
  );
}

function AgentMessageItem({ item }: { item: Extract<TurnItem, { kind: "agentMessage" }> }) {
  const store = useDockStore();
  const threadId = useContext(ThreadIdContext);
  const subagents = useSubagents(threadId);
  const from = handleOf(subagents, item.from);
  const onOpen = () => store.openSubagent(threadId, item.from);
  if (item.to !== null) {
    return <AgentBubble from={from} to={handleOf(subagents, item.to)} text={item.text} outgoing={false} onOpen={onOpen} />;
  }
  if (item.type === "turn_end") {
    return (
      <AgentTurnEnd from={from} interrupted={item.interrupted} durationMs={item.durationMs} text={item.text} onOpen={onOpen} />
    );
  }
  return <AgentBubble from={from} to={MAIN_HANDLE} text={item.text} outgoing={false} onOpen={onOpen} />;
}

function Note({ icon: Icon, children }: { icon: typeof CircleCheck; children: ReactNode }) {
  return (
    <div className="enter-fade flex min-w-0 shrink-0 items-center gap-1.5 text-[12px] text-ink-4">
      <Icon size={12} className="shrink-0" />
      <span className="min-w-0 truncate">{children}</span>
    </div>
  );
}

/**
 * 载入历史时的占位：一个用户气泡 + 三行回复的骨架，中间浮一个「正在载入」胶囊。
 * 设计：wonder-ui/chat/TranscriptLoading（bilo）。晚 150ms 才淡入，读得快就不闪。
 */
function LoadingSkeleton() {
  const bone = "h-3 rounded-sm animate-pulse";
  return (
    <div className="enter-fade relative flex flex-1 flex-col [animation-delay:150ms]">
      <div className="mx-auto flex w-full max-w-[868px] flex-col gap-7 px-4 pt-6">
        <div className="flex justify-end">
          <div className="flex w-[320px] flex-col gap-2 rounded-[14px] rounded-br-sm bg-fill p-3.5">
            <div className={`${bone} w-full bg-line-strong`} />
            <div className={`${bone} w-[180px] bg-line-strong`} />
          </div>
        </div>
        <div className="flex flex-col gap-2.5">
          <div className={`${bone} w-[75%] bg-line`} />
          <div className={`${bone} w-[60%] bg-line`} />
          <div className={`${bone} w-[45%] bg-line`} />
        </div>
      </div>
      <div className="absolute inset-x-0 top-1/2 flex justify-center">
        <div className="flex h-10 items-center gap-2 rounded-full border border-line-strong bg-white px-5 shadow-md">
          <LoaderCircle size={14} className="animate-spin text-accent" />
          <span className="text-xs font-medium text-ink">正在载入会话记录…</span>
        </div>
      </div>
    </div>
  );
}

/** 时间线里一条权限记录的尾巴：有描述说描述（悬停看命令），没有就是摘要首行。 */
function PermissionRecord({ summary }: { summary: string }) {
  const { main, note } = permissionParts(summary);
  return note ? (
    <span className="text-ink-4" title={main}>
      {" "}
      · {note}
    </span>
  ) : (
    <span className="font-mono text-ink-5"> · {main}</span>
  );
}
