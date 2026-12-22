// 对话流里的一次工具调用：正文列里一行动作（记号 + 手写动词 + 对着谁 + 用时），右边一张卡演它在干什么。
// 卡的几个样子：等你批准（橙，按钮在卡上）→ 正在演 → 做完停一会儿 → 收成一行结果；点一下看全文。

import { Fragment, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import type { CallChanges, PendingItem, ThreadState } from "dock-core";
import { currentActivity, elapsedMs, subagentForToolCall, toolCallCount } from "dock-core";
import { toolCardFeatures, useToolCardRevision } from "../../registry";
import { formatSeconds, hasToolBody, Ticker, ToolAttachments, ToolBody, ToolCard, toolLine } from "../../../components/ToolCard";
import { activityText, argRole, birthOf, clock, recentSteps, resultText, SETTLED_LABEL, usageOf, useNow } from "../../../components/SubagentCard";
import { todoItems } from "../../../components/tools/specs";
import { useDockStore, useSubagents, useThreadSelector } from "../../../dock/store";
import { useToolOutput, type WritingItem } from "../../../dock/liveTools";
import { permissionParts } from "../../../dock/permission";
import { prefs } from "../../../dock/prefs";
import { AGENT_TONES, TONES, TYPE, ex } from "../theme";
import { doingOf } from "../../../dock/activity";
import { drawingOf } from "../../../dock/drawing";
import { agentPerson } from "../figure";
import { Head } from "../folk/Head";
import { StampIcon, stampForTool, type StampId } from "../stamps";
import { called, kindOf, lineCount, newText, parseTests, pattern, resultLine, shortResult, targetOf, verbOf, type ActKind, type ToolItem } from "./acts";
import { DiffBody, DrawingBody, ReadBody, SearchBody, ShellBody } from "./bodies";
import { StageCard } from "./card";
import { Touched, TouchedLine, useAgentChanges, useCallChanges } from "./changes";
import { useStage } from "./context";
import type { Spot } from "./director";
import { Glyph, Stamp, TestDots, type GlyphState } from "./sketch";

/** 做完的卡至少再展开这么久：工具常常几毫秒就跑完，看不清就收了。 */
const HOLD_MS: Partial<Record<ActKind, number>> = { search: 2600, read: 2600 };
const HOLD_DEFAULT_MS = 2000;
/** 收起的卡：做完的用灰线，别一列全是颜色；没成的照样红。 */
const QUIET = ex("#ced4da");

/** 挂上来的时候它正在发生（不是翻历史翻出来的）。 */
function useFresh(item: ToolItem): boolean {
  return useState(() => item.status === "running" || Date.now() - (item.endedAt ?? item.startedAt) < 1200)[0];
}

/** 一行动作 → 它在内容里的位置（折起来了就是折叠区那一行）；同时是小人站的地方。 */
function useRowSpot(id: string): { row: React.RefObject<HTMLDivElement | null>; spot: () => Spot | null } {
  const { director } = useStage();
  const row = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => director.addAnchor(id, row.current!), [director, id]);
  const spot = () => {
    const el = row.current;
    if (!el) return null;
    const fold = director.foldOf(el);
    if (fold !== null) return { y: fold, folded: true };
    const y = director.topOf(el);
    return y < 0 ? null : { y: y + 16, folded: false };
  };
  return { row, spot };
}

/** 刚搜过什么：读文件时把有关的行标出来（同一轮里、这次调用之前最近的一次搜索）。 */
function searchedBefore(thread: ThreadState, itemId: string): string {
  const turn = thread.turns[thread.turns.length - 1];
  const owner = turn?.items.some((i) => i.id === itemId) ? turn : thread.turns.find((t) => t.items.some((i) => i.id === itemId));
  if (!owner) return "";
  let found = "";
  for (const i of owner.items) {
    if (i.id === itemId) break;
    if (i.kind === "tool" && called(i).name === "grep") found = pattern(called(i).args);
  }
  return found;
}

export function ActRow({ item, threadId }: { item: ToolItem | WritingItem; threadId: string }) {
  // 功能认领的产物（工作流、项目任务的卡）自己画，不进舞台。认领要等功能的数据到，数据变了重算。
  useToolCardRevision();
  const claimed = toolCardFeatures().some((f) => f.isArtifact?.(item.name, item.arguments));
  if (claimed && !("writing" in item)) {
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
      />
    );
  }
  return kindOf(item.name) === "agent" ? <AgentRow item={item} threadId={threadId} /> : <PlainRow item={item} threadId={threadId} />;
}

function PlainRow({ item, threadId }: { item: ToolItem | WritingItem; threadId: string }) {
  const store = useDockStore();
  const { director, layout, claims } = useStage();
  const { row, spot } = useRowSpot(item.id);
  const writing = "writing" in item;
  const running = item.status === "running";
  const fresh = useFresh(item);
  const { name, args } = called(item);
  const kind = kindOf(name);
  const live = useToolOutput(running && !writing ? threadId : null, item.id);
  const pending = useSyncExternalStore(claims.subscribe, () => (claims.current?.itemId === item.id ? claims.current.pending : null));
  const latest = useSyncExternalStore(director.subscribe, () => director.latest === item.id);
  const recent = useSyncExternalStore(director.subscribe, () => director.isRecent(item.id));
  const changed = useCallChanges(threadId, item.id);
  // 编辑工具改的就是它正演着的那一个；别的调用动了哪些文件要另外说。
  const touched = kind === "edit" || kind === "write" ? null : changed;
  const lookFor = useThreadSelector(kind === "read" ? threadId : null, (t) => searchedBefore(t, item.id));
  const [held, setHeld] = useState(fresh);
  const [open, setOpen] = useState<boolean | null>(null);
  const [stamp, setStamp] = useState<boolean | null>(null);

  useEffect(() => {
    if (fresh) director.setLatest(item.id);
  }, [director, fresh, item.id]);
  useEffect(() => {
    if (running || !held) return;
    const t = window.setTimeout(() => setHeld(false), HOLD_MS[kind] ?? HOLD_DEFAULT_MS);
    return () => window.clearTimeout(t);
  }, [running, held, kind]);
  // 跑挂了：卡抖一下。
  const was = useRef(item.status);
  useEffect(() => {
    if (was.current === "running" && item.status === "failed") director.shakeCard(item.id);
    was.current = item.status;
  }, [director, item.id, item.status]);
  useEffect(() => {
    if (stamp === null) return;
    const t = window.setTimeout(() => setStamp(null), 1200);
    return () => window.clearTimeout(t);
  }, [stamp]);
  useClaimSight(pending, row);

  const failed = item.status === "failed" || item.status === "denied";
  const spec = toolLine(name, args);
  const verb = verbOf(item) ?? spec.verb;
  const todo = kind === "todo" ? todoSummary(item.output) : null;
  // 路径还在一个个字往外写：写完（开始写别的参数了）再报文件名，不闪半截。
  const naming = writing && (kind === "edit" || kind === "write" || kind === "read") && Object.keys(args).length < 2;
  const target = naming ? { text: "", mono: true, title: "" } : verbOf(item) ? targetOf(item) : { text: spec.summary ?? spec.detail, mono: !spec.summary, title: spec.detail };
  const openable = hasToolBody({ tool: item.name, args: item.arguments, output: item.output, status: item.status, threadId, itemId: item.id, images: item.images });
  const acting = pending !== null || running || (fresh && (latest || (held && recent)));
  const full = open === true && openable;
  const showing = full || (open !== false && acting);
  // TODO 钉在左边（或收成小标签）时，这一行不用再配一张卡。
  const hasCard = kind !== "todo" || layout.todo === "none";
  const line = todo ? "" : resultLine(item, changed);
  const toggle = openable || acting ? () => setOpen(!showing) : undefined;
  const decide = (allow: boolean, always = false) => {
    setStamp(allow);
    director.shakeCard(item.id);
    void store.resolvePermission(threadId, allow, always);
  };

  const state: GlyphState = pending ? "ask" : running ? "run" : failed ? "bad" : item.status === "cancelled" ? "off" : "ok";
  const tone = pending ? TONES.waiting.stroke : running ? TONES.running.stroke : failed ? TONES.failed.stroke : showing && fresh ? TONES.done.stroke : QUIET;

  let body: ReactNode;
  if (pending) body = <AskBody pending={pending} item={item} kind={kind} onDecide={decide} />;
  else if (full) body = <ToolBody tool={item.name} args={item.arguments} output={item.output} status={item.status} threadId={threadId} itemId={item.id} images={item.images} approval={item.approval} />;
  else if (showing) body = <ActingBody item={item} kind={kind} writing={writing} play={fresh && !running} live={live} lookFor={lookFor ?? ""} threadId={threadId} />;

  return (
    <div className="od-act" data-od-act={item.id}>
      <div ref={row} className="flex h-8 min-w-0 items-center gap-2">
        <button type="button" disabled={!toggle} onClick={toggle} title={target.title || undefined} className="group/act flex h-8 min-w-0 flex-1 items-center gap-2 text-left">
          <Glyph state={state} draw={fresh} />
          <span className="sw-hand shrink-0 text-[17px] leading-none text-ink">{todo ? todo.verb : verb}</span>
          <span className={`min-w-0 truncate ${target.mono && !todo ? "font-mono text-[13.5px] text-ink-3" : "text-[14.5px] text-ink-3"} ${toggle ? "group-hover/act:text-ink" : ""}`}>{todo ? todo.text : target.text}</span>
          <Tags item={item} />
          <span className="ml-auto flex shrink-0 items-center gap-2 pl-2 text-[13px] tabular-nums text-ink-5">
            {layout.mode === "inline" && !showing && line && <span className="max-w-[180px] truncate text-ink-4">{line}</span>}
            {writing ? "在写" : running ? <Ticker since={item.startedAt} /> : item.endedAt && item.endedAt - item.startedAt >= 100 ? formatSeconds(item.endedAt - item.startedAt) : null}
          </span>
        </button>
      </div>
      <ToolAttachments tool={item.name} args={item.arguments} output={item.output} status={item.status} startedAt={item.startedAt} threadId={threadId} itemId={item.id} />
      {hasCard && (showing ? body !== null : layout.mode !== "inline" && line !== "") && (
        <StageCard id={item.id} spot={spot} fresh={fresh} tone={tone} live={running} bg={pending ? TONES.waiting.bg : undefined} slim={!showing} onClick={showing ? undefined : toggle}>
          {showing ? (
            <>
              <CardHead stamp={stampForTool(name)} title={pending ? `能${verb === "跑测试" ? "跑" : kind === "other" || kind === "web" ? "用" : verb}吗？` : cardTitle(kind, verb, target.text)} meta={<CardMeta item={item} kind={kind} pending={!!pending} changed={changed} />} onClose={pending || running ? undefined : () => setOpen(false)} />
              <div className={full ? "od-full thin-scroll" : "px-3 pb-3"}>{body}</div>
              {touched && (
                <div className="mx-3 mb-3 border-t border-dashed border-line pt-2">
                  <Touched changes={touched} max={full ? 12 : 3} />
                </div>
              )}
            </>
          ) : (
            <MiniLine item={item} text={line} touched={touched} />
          )}
          {stamp !== null && <Stamp ok={stamp} />}
        </StageCard>
      )}
    </div>
  );
}

const cardTitle = (kind: ActKind, verb: string, text: string) => (kind === "shell" || kind === "read" || kind === "edit" || kind === "write" ? text : `${verb} ${text}`.trim());

/** 权限条目看不看得见：看得见就不用在底下再放一张。 */
function useClaimSight(pending: PendingItem | null, row: React.RefObject<HTMLDivElement | null>) {
  const { claims } = useStage();
  useLayoutEffect(() => {
    const el = row.current;
    if (!pending || !el) return;
    const id = pending.id;
    claims.show(id, true);
    const io = new IntersectionObserver((entries) => claims.show(id, entries[entries.length - 1].isIntersecting), { threshold: 0.5 });
    io.observe(el);
    return () => {
      io.disconnect();
      claims.show(id, false);
    };
  }, [claims, pending, row]);
}

/** 行尾的小字：智能授权放行、被拒、中断——经典工具卡上有的都留着。 */
function Tags({ item }: { item: ToolItem }) {
  const tag = (text: string, tone: { text: string; pill: string }, title?: string) => (
    <span title={title} className={`${TYPE.action} shrink-0 rounded-[6px] px-1.5 leading-[18px]`} style={{ color: tone.text, background: tone.pill }}>
      {text}
    </span>
  );
  if (item.status === "denied") return item.approval?.by === "timeout" ? tag("没人批准", TONES.failed, item.approval.reason) : tag("你拒绝了", TONES.failed);
  if (item.status === "cancelled") return tag("已中断", TONES.waiting);
  if (item.approval?.by === "judge") return tag("智能授权", TONES.idle, `智能授权放行：${item.approval.reason}`);
  return null;
}

export function CardHead({ stamp, title, meta, onClose }: { stamp: Parameters<typeof StampIcon>[0]["id"] | ReactNode; title: string; meta?: ReactNode; onClose?: () => void }) {
  return (
    <div className="flex h-9 items-center gap-2 px-3 pt-0.5" onClick={onClose} style={onClose ? { cursor: "pointer" } : undefined} title={onClose ? "收起" : undefined}>
      {typeof stamp === "string" ? <StampIcon id={stamp as StampId} height={19} /> : stamp}
      <span className="sw-hand min-w-0 truncate text-[15.5px] leading-[1.3] text-ink">{title}</span>
      <span className={`${TYPE.meta} ml-auto max-w-[46%] shrink-0 truncate tabular-nums`}>{meta}</span>
    </div>
  );
}

function CardMeta({ item, kind, pending, changed }: { item: ToolItem; kind: ActKind; pending: boolean; changed: CallChanges | null }) {
  const { args } = called(item);
  if (pending) return "等你";
  if (kind === "edit" || kind === "write") {
    // Dock 按盘上算的更准（全部替换、覆盖已有文件）；还没报来时按参数数。
    const { add, del } = changed ? { add: changed.added, del: changed.removed } : lineCount(typeof args.old_string === "string" ? args.old_string : "", newText(args));
    return (
      <>
        <span style={{ color: TONES.done.text }}>+{add}</span> {(kind === "edit" || del > 0) && <span style={{ color: TONES.failed.text }}>−{del}</span>}
      </>
    );
  }
  if (item.status === "running") return "在跑";
  return kind === "shell" ? "" : shortResult(item, changed);
}

/** 收起的卡：一行结果，和左边那一行对齐。 */
function MiniLine({ item, text, touched }: { item: ToolItem; text: string; touched: CallChanges | null }) {
  const bad = item.status === "failed" || item.status === "denied";
  if (touched && !bad) {
    // 动了文件的，说动了什么比最后一行输出要紧；测试结果照样留着。
    const lead = parseTests(item.output)?.done ? text : undefined;
    return (
      <div className="flex h-8 items-center gap-2 px-3">
        <span className={`${TYPE.body} min-w-0 truncate`} title={touched.files.map((f) => f.file.path).join("\n")}>
          <TouchedLine changes={touched} lead={lead} />
        </span>
      </div>
    );
  }
  return (
    <div className="flex h-8 items-center gap-2 px-3">
      <span className={`${TYPE.body} min-w-0 truncate ${kindOf(called(item).name) === "shell" && !parseTests(item.output)?.done ? "font-mono !text-[12px]" : ""}`} style={bad ? { color: TONES.failed.text } : undefined} title={text}>
        {text}
      </span>
    </div>
  );
}

function ActingBody({ item, kind, writing, play, live, lookFor, threadId }: { item: ToolItem; kind: ActKind; writing: boolean; play: boolean; live: ReturnType<typeof useToolOutput>; lookFor: string; threadId: string }) {
  const { name, args } = called(item);
  if (item.status === "failed" && kind !== "shell") {
    return <div className={`${TYPE.mono} max-h-[120px] overflow-hidden whitespace-pre-wrap break-words !text-[#c92a2a]`}>{item.output.trim()}</div>;
  }
  // 画布：正文在画布上演，这里只列说的话。有图的（看一眼画面、素材图鉴）照样看图。
  const drawing = item.images.length === 0 ? drawingOf(name, args) : null;
  if (drawing && (drawing.steps.length > 0 || drawing.things.length > 0)) return <DrawingBody drawing={drawing} writing={writing || item.status === "running"} />;
  if (writing && kind !== "edit" && kind !== "write") return <div className={`${TYPE.meta} py-1`}>想好了，正要动手…</div>;
  if (kind === "search" && name === "grep") {
    const body = <SearchBody item={item} play={play} />;
    if (item.status === "running" || /:\d+:/.test(item.output)) return body;
  }
  if (kind === "read" && name === "read_file" && item.images.length === 0) return <ReadBody item={item} play={play} lookFor={lookFor} />;
  if (kind === "edit" || kind === "write") return <DiffBody item={item} writing={writing} />;
  if (kind === "shell") return <ShellBody item={item} live={live} />;
  if (item.status === "running") {
    const wait = name === "handoff_to_user" ? "等你做完，在下面点「已完成」" : name === "ask_user_question" ? "等你回答，在下面选" : "等它回来…";
    return <div className={`${TYPE.meta} py-1`}>{wait}</div>;
  }
  // 别的工具：经典工具卡的正文，压矮一点。
  return (
    <div className="od-peek">
      <ToolBody tool={item.name} args={item.arguments} output={item.output} status={item.status} threadId={threadId} itemId={item.id} images={item.images} approval={item.approval} />
    </div>
  );
}

/** 路径只在斜杠后面折行，不从文件名中间断开。 */
function PathText({ path }: { path: string }) {
  return path.split("/").map((part, i) => (
    <Fragment key={i}>
      {i > 0 && (
        <>
          /<wbr />
        </>
      )}
      {part}
    </Fragment>
  ));
}

/** 等你点头：要放行的东西写全（命令一个字不截），改文件的把要改的也亮出来。 */
function AskBody({ pending, item, kind, onDecide }: { pending: PendingItem; item: ToolItem; kind: ActKind; onDecide: (allow: boolean, always?: boolean) => void }) {
  if (pending.kind !== "permission") return null;
  const { main, note } = permissionParts(pending.summary);
  const editing = kind === "edit" || kind === "write";
  const tool = pending.toolName || "这个工具";
  return (
    <div className="flex flex-col gap-2.5">
      {note && <div className={TYPE.body}>{note}</div>}
      <div className={`${TYPE.mono} thin-scroll max-h-[152px] overflow-y-auto whitespace-pre-wrap [overflow-wrap:anywhere]`}>{editing ? <PathText path={targetOf(item).title} /> : main}</div>
      {editing && <DiffBody item={item} writing={false} />}
      <div className="flex flex-wrap gap-2">
        <button type="button" onClick={() => onDecide(true)} className="od-btn od-btn-main">
          允许
        </button>
        <button type="button" title={`这个会话里 ${tool} 以后不再问（子代理也算），重开会话后恢复询问`} onClick={() => onDecide(true, true)} className="od-btn">
          这次会话都允许
        </button>
        <button type="button" onClick={() => onDecide(false)} className="od-btn">
          拒绝
        </button>
      </div>
    </div>
  );
}

function todoSummary(output: string): { verb: string; text: string } {
  const items = todoItems(output);
  if (!items.length) return { verb: "列要做的事", text: "" };
  const done = items.filter((t) => t.status === "completed").length;
  const now = items.find((t) => t.status === "in_progress");
  if (done === 0) return { verb: `要做 ${items.length} 件事`, text: now ? `先 ${now.text}` : "" };
  if (done === items.length) return { verb: `${items.length} 件都做完了`, text: "" };
  return { verb: `做完 ${done}/${items.length}`, text: now ? `接着 ${now.text}` : "" };
}

// ---- 子代理 ----

function AgentRow({ item, threadId }: { item: ToolItem; threadId: string }) {
  const store = useDockStore();
  const { director, layout } = useStage();
  const { row, spot } = useRowSpot(item.id);
  const fresh = useFresh(item);
  const sub = subagentForToolCall(useSubagents(threadId), item.id);
  const status = sub?.info.status ?? (item.status === "running" ? "running" : item.status === "failed" ? "failed" : "completed");
  const running = status === "running";
  const now = useNow(running);
  const elapsed = sub ? elapsedMs(sub, now) : (item.endedAt ?? now) - item.startedAt;
  const said = String(item.arguments.description ?? "") || targetOf(item).text;
  const role = sub?.info.role || argRole(item);
  const result = (sub ? sub.info.output : resultText(item.output)).trim();
  const error = status === "failed" ? sub?.info.error || "子代理出错了，Dock 没给原因。" : "";
  const usage = sub ? usageOf(sub.info) : null;
  const steps = sub ? recentSteps(sub.thread) : [];
  const tools = sub ? toolCallCount(sub) : null;
  const touched = useAgentChanges(threadId, sub?.info.agentId ?? null);
  const birth = birthOf(sub?.info.lineage?.context ?? item.arguments.context);
  const background = running && item.arguments.run_in_background === true;
  const [held, setHeld] = useState(fresh);
  const openIt = sub ? () => store.openSubagent(threadId, sub.info.agentId) : undefined;
  const id = item.id;
  // 和 2D 画布上那个子代理是同一个人。
  const kid = agentPerson(role, `${threadId}/${sub?.info.agentId ?? id}`);

  useEffect(() => {
    if (fresh) director.setLatest(id);
  }, [director, fresh, id]);
  // 小人走出去、拿着结果走回来。历史里的不演。
  useEffect(() => {
    if (running) director.sendKid(id, "out", fresh, kid);
    else director.sendKid(id, "back", fresh, kid, status === "completed");
  }, [director, id, running, fresh, kid, status]);
  const doing = useMemo(() => (sub ? doingOf(sub.thread) : null), [sub]);
  useEffect(() => {
    if (running && doing && doing.kind !== "idle" && doing.kind !== "done") director.kidDoing(id, doing);
  }, [director, id, running, doing]);
  useEffect(() => () => director.sendKid(id, "gone", false), [director, id]);
  useEffect(() => {
    if (running || !held) return;
    const t = window.setTimeout(() => setHeld(false), 3200);
    return () => window.clearTimeout(t);
  }, [running, held]);

  const showing = running || held;
  const tone = running || showing ? AGENT_TONES[status].stroke : status === "failed" ? TONES.failed.stroke : QUIET;
  const state: GlyphState = running ? "run" : status === "failed" ? "bad" : status === "cancelled" ? "off" : "ok";
  const line = error || result.split("\n").find((l) => l.trim())?.replace(/^[#>*\-\s]+/, "") || SETTLED_LABEL[status] || "";
  const facts = [tools !== null && `${tools} 次工具`, touched && touched.files.length > 0 && `动了 ${touched.files.length} 个文件`, usage && `上下文 ${usage.percent}%`, birth, background && "后台"].filter(Boolean).join(" · ");
  return (
    <div className="od-act" data-od-act={id}>
      <div ref={row} className="flex h-8 min-w-0 items-center gap-2">
        <button type="button" disabled={!openIt} onClick={openIt} title={openIt ? "看它的整个过程" : targetOf(item).title} className="group/act flex h-8 min-w-0 flex-1 items-center gap-2 text-left">
          <Glyph state={state} draw={fresh} />
          <span className="sw-hand shrink-0 text-[17px] leading-none text-ink">派子代理</span>
          <span className="min-w-0 truncate text-[14.5px] text-ink-3 group-enabled/act:group-hover/act:text-ink">{said}</span>
          <span className="ml-auto shrink-0 pl-2 text-[13px] tabular-nums text-ink-5">{clock(elapsed)}</span>
        </button>
      </div>
      {(showing || layout.mode !== "inline") && (
        <StageCard id={id} spot={spot} fresh={fresh} tone={tone} live={running} slim={!showing} onClick={openIt} title={facts || undefined}>
          {showing ? (
            <>
              <CardHead stamp={<Head person={kid} size={26} mood={status === "failed" ? "sad" : running ? "calm" : "happy"} className="-my-1" />} title={role} meta={facts || undefined} />
              <div className="flex flex-col gap-1 px-3 pb-3">
                {running ? (
                  <>
                    {steps.map((s) => {
                      const l = toolLine(called(s).name, called(s).args);
                      const verb = verbOf(s) ?? l.verb;
                      const what = verbOf(s) ? targetOf(s).text : (l.summary ?? l.detail);
                      return (
                        <div key={s.id} className="enter-fade flex min-w-0 items-center gap-1.5">
                          <Glyph state={s.status === "running" ? "run" : s.status === "completed" ? "ok" : "bad"} draw />
                          <span className="sw-hand shrink-0 text-[14px] leading-none text-ink-2">{verb}</span>
                          <span className={`${TYPE.mono} min-w-0 truncate`}>{what}</span>
                        </div>
                      );
                    })}
                    {(steps.length === 0 || steps[steps.length - 1].status !== "running") && <div className={TYPE.meta}>{sub ? activityText(currentActivity(sub), true) : "正要出发…"}</div>}
                  </>
                ) : (
                  <div className={`${TYPE.body} line-clamp-3 whitespace-pre-wrap break-words`} style={error ? { color: TONES.failed.text } : undefined}>
                    {error || result || (status === "cancelled" ? "停下了" : sub ? "没有留下话" : "过程没有保留（Dock 重启过）")}
                  </div>
                )}
                {!running && touched && (
                  <div className="mt-1 border-t border-dashed border-line pt-2">
                    <Touched changes={touched} />
                  </div>
                )}
              </div>
            </>
          ) : (
            <div className="flex h-8 items-center gap-2 px-3">
              <Head person={kid} size={22} mood={status === "failed" ? "sad" : "happy"} />
              <span className={`${TYPE.body} min-w-0 truncate`} style={error ? { color: TONES.failed.text } : undefined} title={line}>
                {line}
              </span>
            </div>
          )}
        </StageCard>
      )}
    </div>
  );
}

/** 依据卡里那一排测试（见 reply.tsx）。 */
export function TestsOf({ item }: { item: ToolItem }) {
  const tests = useMemo(() => parseTests(item.output), [item.output]);
  return tests?.cases.length ? <TestDots cases={tests.cases} running={false} /> : null;
}
