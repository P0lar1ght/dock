// 工作流的 agent 流程图：左边阶段轨，右边一条主干往下走。
// 子代理是卡片，并行是扇出再汇合，提前结束 / 暂停是向右的侧出口，日志是连线旁的灰字。
// 插件页画静态图（点节点看详情）；对话流的运行卡传 `live`，按子代理状态点亮、点卡片开子代理面板。
import { createContext, Fragment, useContext, useMemo, type ReactNode } from "react";
import {
  ArrowRight,
  Bot,
  CircleCheck,
  CirclePause,
  Diamond,
  FileText,
  Flag,
  Hand,
  OctagonX,
  Play,
  Repeat,
  ScrollText,
  ShieldAlert,
  Split,
  SquareDashed,
} from "lucide-react";
import type { WorkflowAgentRow, WorkflowRun } from "dock-core";
import type { AgentSpec, FlowNode, FlowOutline } from "../plugins/outline";
import { clock } from "../SubagentCard";
import {
  buildModel,
  exitOf,
  isTemplated,
  forParts,
  guardOf,
  matchRun,
  phaseState,
  rowsStatus,
  spine,
  type Exit,
  type FlowModel,
  type Guard,
  type Note,
  type PhaseState,
  type RunMatch,
  type Section,
  type Selection,
} from "./model";

export type { Selection } from "./model";

export interface LiveRun {
  run: WorkflowRun;
  now: number;
  /** 这个子代理的用时（在跑的算到现在）。 */
  elapsed: (row: WorkflowAgentRow) => number;
  /** 在跑的子代理正在干什么（「读 src/main.rs」）。 */
  activity: (row: WorkflowAgentRow) => string | null;
  /** 能不能在右侧打开它的过程（子代理面板里有它才行）。 */
  canOpen: (row: WorkflowAgentRow) => boolean;
  onOpen: (row: WorkflowAgentRow) => void;
}

export interface FlowGraphProps {
  outline: FlowOutline;
  /** `card`：对话流里的运行卡，排得紧一些。 */
  density?: "page" | "card";
  live?: LiveRun | null;
  selected?: Selection | null;
  onSelect?: (selection: Selection) => void;
}

interface Flow {
  model: FlowModel;
  dense: boolean;
  live: LiveRun | null;
  match: RunMatch | null;
  selected: Selection | null;
  onSelect: ((selection: Selection) => void) | null;
}

const FlowCtx = createContext<Flow | null>(null);

function useFlow(): Flow {
  const flow = useContext(FlowCtx);
  if (!flow) throw new Error("FlowGraph 之外");
  return flow;
}

const LINE = "bg-[#d1d1d6]";

export function FlowGraph({ outline, density = "page", live = null, selected = null, onSelect }: FlowGraphProps) {
  const model = useMemo(() => buildModel(outline), [outline]);
  const run = live?.run ?? null;
  const match = useMemo(() => (run ? matchRun(model, run) : null), [model, run]);
  const flow: Flow = { model, dense: density === "card", live, match, selected, onSelect: onSelect ?? null };
  // 对不上节点的子代理按阶段归到那一段的段尾；阶段不是顶层一段的（写在分支里的 phase）归最后一段。
  const strays = new Map<number, WorkflowAgentRow[]>();
  for (const row of match?.stray ?? []) {
    const at = model.sections.findIndex((s) => s.title === (row.phase ?? null));
    const key = at < 0 ? model.sections.length - 1 : at;
    strays.set(key, [...(strays.get(key) ?? []), row]);
  }
  return (
    <FlowCtx.Provider value={flow}>
      <div className="flex min-w-0 flex-col">
        {model.sections.map((section, i) => (
          <SectionView key={`${i}-${section.title ?? "_start"}`} section={section} strays={strays.get(i) ?? []} />
        ))}
        <EndRow />
      </div>
    </FlowCtx.Provider>
  );
}

// ---- 阶段 ----

function SectionView({ section, strays }: { section: Section; strays: WorkflowAgentRow[] }) {
  const { model, dense, live } = useFlow();
  const state = phaseState(section.title, model, live?.run ?? null);
  const dim = state === "pending" || state === "skipped";
  return (
    <div className="grid grid-cols-[24px_minmax(0,1fr)] gap-x-3">
      <div className="flex flex-col items-center">
        <PhaseBadge no={section.no} start={section.title === null} state={state} />
        <span aria-hidden className={`w-px flex-1 ${state === "done" ? "bg-[#34c75966]" : "bg-[#e0e0e5]"}`} />
      </div>
      <div className={`motion-colors min-w-0 transition-opacity ${dense ? "pb-4" : "pb-7"} ${dim ? "opacity-55" : ""}`}>
        <div className="flex min-h-6 flex-wrap items-baseline gap-x-2 gap-y-0.5 pt-[3px]">
          <span className={`font-semibold text-ink ${dense ? "text-[12.5px]" : "text-[13.5px]"}`}>{section.title === null ? "开始" : <Tpl text={section.title} />}</span>
          {section.detail && <span className={`min-w-0 text-ink-4 ${dense ? "text-[11.5px]" : "text-[12px]"}`}>{section.detail}</span>}
          <PhaseTag state={state} />
        </div>
        {section.nodes.length > 0 && <Steps nodes={section.nodes} />}
        {strays.length > 0 && <Strays rows={strays} />}
      </div>
    </div>
  );
}

function PhaseBadge({ no, start, state }: { no: number | null; start: boolean; state: PhaseState }) {
  const base = "relative z-[1] flex size-6 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold motion-colors";
  const look =
    state === "done"
      ? "bg-[#34c759] text-white"
      : state === "current"
        ? "bg-accent text-white shadow-[0_0_0_4px_rgba(10,132,255,0.16)]"
        : state === "stopped"
          ? "bg-[#ff3b30] text-white"
          : state === "pending" || state === "skipped"
            ? "border border-dashed border-[#c7c7cc] bg-white text-ink-4"
            : "border border-[#d1d1d6] bg-white text-ink-2";
  return (
    <span className={`${base} ${look}`}>
      {state === "done" ? (
        <CircleCheck size={14} strokeWidth={2.4} />
      ) : start ? (
        <Play size={10} fill="currentColor" className="ml-px" />
      ) : (
        (no ?? "·")
      )}
      {state === "current" && <span aria-hidden className="breathe absolute inset-[-4px] rounded-full border border-accent/40" />}
    </span>
  );
}

function PhaseTag({ state }: { state: PhaseState }) {
  const text = { current: "进行中", skipped: "没走到", stopped: "停在这里" }[state as string];
  if (!text) return null;
  const tone = state === "current" ? "text-accent" : state === "stopped" ? "text-[#c0392b]" : "text-ink-4";
  return <span className={`text-[11px] font-medium ${tone}`}>{text}</span>;
}

/** 收尾那一格：静态图是「结束」，运行卡上是这条 run 的结局。 */
function EndRow() {
  const { live, dense } = useFlow();
  const run = live?.run ?? null;
  const tone =
    !run || run.status === "running"
      ? { badge: "border border-[#d1d1d6] bg-white text-ink-4", text: "text-ink-3", label: run ? "还没结束" : "结束" }
      : run.status === "completed"
        ? { badge: "bg-[#34c759] text-white", text: "text-[#1d7a35]", label: "完成" }
        : run.status === "paused"
          ? { badge: "bg-[#ff9f0a] text-white", text: "text-[#b25e00]", label: "暂停" }
          : run.status === "cancelled"
            ? { badge: "bg-[#8e8e93] text-white", text: "text-ink-3", label: "已停止" }
            : { badge: "bg-[#ff3b30] text-white", text: "text-[#c0392b]", label: "失败" };
  const reason = run && (run.status === "failed" || run.status === "paused") ? run.error : null;
  return (
    <div className="grid grid-cols-[24px_minmax(0,1fr)] gap-x-3">
      <div className="flex justify-center">
        <span className={`motion-colors flex size-6 items-center justify-center rounded-full ${tone.badge}`}>
          <Flag size={11} fill={run && run.status !== "running" ? "currentColor" : "none"} />
        </span>
      </div>
      <div className="flex min-w-0 flex-col pt-[3px]">
        <span className={`font-semibold ${tone.text} ${dense ? "text-[12.5px]" : "text-[13.5px]"}`}>{tone.label}</span>
        {reason && <span className="mt-0.5 whitespace-pre-wrap break-words text-[11.5px] text-[#c0392b]">{reason}</span>}
      </div>
    </div>
  );
}

// ---- 一列步骤 ----

/** 一条主干。`lead`：第一步上面要不要先画一段进来的连线（框里的那列不要）。 */
function Steps({ nodes, lead = true }: { nodes: FlowNode[]; lead?: boolean }) {
  const items = spine(nodes);
  return (
    <div className="flex w-full min-w-0 flex-col items-center">
      {items.map((item, i) => (
        <Fragment key={i}>
          {(lead || i > 0 || item.notes.length > 0) && <Edge notes={item.notes} />}
          {item.node && <Step node={item.node} file={item.file} />}
        </Fragment>
      ))}
    </div>
  );
}

function Edge({ notes }: { notes: Note[] }) {
  const { dense } = useFlow();
  if (!notes.length) return <span aria-hidden className={`w-px shrink-0 ${LINE} ${dense ? "h-3" : "h-4"}`} />;
  return (
    <div className="grid w-full grid-cols-[minmax(0,1fr)_1px_minmax(0,1fr)]">
      <span />
      <span aria-hidden className={LINE} />
      <div className="flex min-w-0 flex-col gap-1 py-2 pl-2.5">
        {notes.map((note, i) => (
          <span key={i} title={note.text} className="flex min-w-0 items-start gap-1 text-[11px] leading-snug text-ink-4">
            {note.kind === "catch" ? (
              <ShieldAlert size={11} className="mt-px shrink-0 text-[#ff9f0a]" />
            ) : (
              <ScrollText size={11} className="mt-px shrink-0 text-ink-5" />
            )}
            <span className="line-clamp-2 min-w-0 break-words">
              {note.kind === "catch" && <span className="text-[#b25e00]">出错时：</span>}
              <Tpl text={note.text} />
            </span>
          </span>
        ))}
      </div>
    </div>
  );
}

function Step({ node, file }: { node: FlowNode; file: string | null }) {
  switch (node.type) {
    case "agent":
      return <AgentNode node={node} spec={node.agent} />;
    case "parallel":
      return <FanOut node={node} />;
    case "gate":
      return <GateCard node={node} />;
    case "finish":
      return <FinishCard node={node} file={file} />;
    case "stop":
      return <StopCard node={node} />;
    case "file":
      return <FileChip node={node} />;
    case "phase":
      return <PhaseChip node={node} />;
    case "branch": {
      const exit = exitOf(node);
      if (exit) return <ExitRow node={node} exit={exit} />;
      const guard = guardOf(node);
      if (guard) return <GuardBox node={node} guard={guard} />;
      return (
        <Box node={node} icon={<Diamond size={11} />} title={<>如果 <Code text={node.cond} /></>}>
          <Lanes lanes={[{ title: "成立", nodes: node.yes }, { title: "否则", nodes: node.no }]} />
        </Box>
      );
    }
    case "switch":
      return (
        <Box node={node} icon={<Split size={12} />} title={<>按 <Code text={node.subject} /> 分支</>}>
          <Lanes lanes={node.arms.map((arm) => ({ title: arm.label, nodes: arm.body }))} />
        </Box>
      );
    case "loop":
      return (
        <Box node={node} dashed icon={<Repeat size={12} />} title={<>依次 · <Over hint={node.hint} /></>}>
          <div className="mt-1">
            <Steps nodes={node.body} lead={false} />
          </div>
        </Box>
      );
    case "try":
      return (
        <Box node={node} icon={<ShieldAlert size={12} />} title="出错有兜底">
          <Lanes lanes={[{ title: "正常", nodes: node.body }, { title: "出错时", nodes: node.catch }]} />
        </Box>
      );
    case "group":
      return (
        <Box node={node} dashed icon={<SquareDashed size={12} />} title={node.title}>
          <div className="mt-1">
            <Steps nodes={node.body} lead={false} />
          </div>
        </Box>
      );
    case "log":
      return null;
  }
}

// ---- 子代理 ----

function AgentNode({ node, spec }: { node: FlowNode; spec: AgentSpec }) {
  const { match } = useFlow();
  return <AgentCard node={node} spec={spec} rows={match?.bySpec.get(spec) ?? []} />;
}

const MODE: Record<string, string> = { "read-only": "只读", "read-write": "可写", execute: "可执行", all: "全部工具" };

function AgentCard({
  node,
  spec,
  rows,
  column = false,
  label,
}: {
  node: FlowNode;
  spec: AgentSpec;
  rows: WorkflowAgentRow[];
  /** 扇出里的一列：占满列宽、只留要紧的。 */
  column?: boolean;
  /** 运行时的真名（`researcher-0`），盖掉模板。 */
  label?: string;
}) {
  const { dense, live, selected, onSelect, model } = useFlow();
  const one = rows.length === 1 ? rows[0] : null;
  const status = live ? rowsStatus(rows) : null;
  const sectionState = live ? phaseState(model.specPhase.get(spec) ?? null, model, live.run) : "static";
  const open = one && live?.canOpen(one) ? () => live.onOpen(one) : null;
  const pick = onSelect ? () => onSelect({ node, spec }) : null;
  const act = open ?? pick;
  const isSelected = selected?.spec === spec && !one;
  const ring =
    status === "running"
      ? "border-accent/50 shadow-[0_0_0_3px_rgba(10,132,255,0.10)]"
      : status === "failed"
        ? "border-[#ff3b3055]"
        : status === "completed"
          ? "border-[#34c75955]"
          : isSelected
            ? "border-accent shadow-[0_0_0_3px_rgba(10,132,255,0.14)]"
            : "border-[#e5e5ea]";
  const outputs = spec.schema.map((f) => f.name);
  const sub =
    one && status === "running"
      ? (live?.activity(one) ?? "运行中")
      : outputs.length
        ? `→ ${outputs.slice(0, 4).join(" · ")}${outputs.length > 4 ? " …" : ""}`
        : "→ 文本";
  const waiting = live && !rows.length;
  return (
    <div
      className={`motion-colors enter-fade flex flex-col rounded-xl border bg-white shadow-[0_1px_2px_rgba(0,0,0,0.05)] ${ring} ${
        column ? "w-full" : dense ? "w-[264px] max-w-full" : "w-[304px] max-w-full"
      } ${waiting ? "opacity-70" : ""}`}
    >
      <button
        type="button"
        disabled={!act}
        onClick={act ?? undefined}
        title={open ? "在右侧查看过程" : pick ? "看提示词和输出" : undefined}
        className={`flex w-full min-w-0 items-start gap-2 rounded-xl text-left enabled:hover:bg-[#f7f9ff] ${dense || column ? "px-2.5 py-2" : "px-3 py-2.5"}`}
      >
        <span
          className={`relative flex shrink-0 items-center justify-center rounded-lg ${dense || column ? "size-6" : "size-7"} ${
            status === "failed" ? "bg-[#fff1f0] text-[#ff3b30]" : status === "completed" ? "bg-[#effaf1] text-[#248a3d]" : "bg-[#eef5ff] text-accent"
          }`}
        >
          {status === "completed" ? <CircleCheck size={14} /> : status === "failed" ? <OctagonX size={14} /> : <Bot size={dense || column ? 13 : 15} />}
          {status === "running" && <span className="breathe absolute -right-0.5 -top-0.5 size-2 rounded-full border border-white bg-accent" />}
        </span>
        <span className="flex min-w-0 flex-1 flex-col">
          <span className="flex min-w-0 items-center gap-1.5">
            <span
              className={`min-w-0 flex-1 font-mono font-semibold text-ink ${
                column ? "line-clamp-2 break-all text-[11.5px]" : `truncate ${dense ? "text-[11.5px]" : "text-[12.5px]"}`
              }`}
            >
              {label ?? (one ? one.label : spec.label ? <Tpl text={spec.label} /> : "子代理")}
            </span>
            {live && one && !column && <RowClock row={one} />}
          </span>
          {!column && (spec.mode || spec.model || spec.effort || spec.role) && (
            <span className="mt-1 flex flex-wrap gap-1">
              {spec.role && <Chip mono>{spec.role}</Chip>}
              {spec.mode && <Chip>{MODE[spec.mode] ?? spec.mode}</Chip>}
              {spec.model && <Chip mono>{spec.model}</Chip>}
              {spec.effort && <Chip>推理 {spec.effort}</Chip>}
            </span>
          )}
          <span className="mt-0.5 flex min-w-0 items-center gap-1.5">
            <span
              className={`min-w-0 flex-1 truncate text-[11px] ${status === "failed" ? "text-[#c0392b]" : status === "running" ? "text-ink-3" : "text-ink-4"}`}
              title={status === "failed" && one?.latestReport ? one.latestReport : undefined}
            >
              {status === "failed" ? (one?.latestReport ?? "失败") : status === "cancelled" ? "已取消" : waiting && sectionState === "skipped" ? "没有跑" : sub}
            </span>
            {live && one && column && <RowClock row={one} />}
          </span>
        </span>
      </button>
      {rows.length > 1 && (
        <div className="flex flex-col border-t border-[#f0f0f2] px-1.5 py-1">
          {rows.map((row) => (
            <RunRow key={row.agentId} row={row} />
          ))}
        </div>
      )}
    </div>
  );
}

/** 一个模板节点跑出了好几个子代理（循环里一个个派的）：每个一行。 */
function RunRow({ row }: { row: WorkflowAgentRow }) {
  const { live } = useFlow();
  if (!live) return null;
  const open = live.canOpen(row);
  return (
    <button
      type="button"
      disabled={!open}
      onClick={() => live.onOpen(row)}
      className="motion-colors flex min-w-0 items-center gap-2 rounded-md px-1.5 py-1 text-left enabled:hover:bg-hover"
    >
      <StatusDot status={row.status} />
      <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-ink-2">{row.label}</span>
      <RowClock row={row} />
    </button>
  );
}

function RowClock({ row }: { row: WorkflowAgentRow }) {
  const { live } = useFlow();
  if (!live) return null;
  return (
    <span className={`shrink-0 font-mono text-[10.5px] ${row.status === "running" ? "font-medium text-accent" : "text-ink-4"}`}>
      {clock(live.elapsed(row))}
    </span>
  );
}

function StatusDot({ status }: { status: WorkflowAgentRow["status"] }) {
  const tone = status === "running" ? "breathe bg-accent" : status === "failed" ? "bg-[#ff3b30]" : status === "completed" ? "bg-[#34c759]" : "bg-[#c7c7cc]";
  return <span className={`size-1.5 shrink-0 rounded-full ${tone}`} />;
}

/** 并行：上面分叉、下面汇合。跑起来以后每列换成真跑的那个子代理。 */
function FanOut({ node }: { node: Extract<FlowNode, { type: "parallel" }> }) {
  const { dense, live, match } = useFlow();
  const ran = live ? node.agents.flatMap((spec) => (match?.bySpec.get(spec) ?? []).map((row) => ({ spec, row }))) : [];
  const over = node.agents.find((spec) => spec.over.length > 0)?.over ?? null;
  let cols: ReactNode[];
  if (ran.length) {
    cols = ran.map(({ spec, row }) => <AgentCard key={row.agentId} node={node} spec={spec} rows={[row]} column label={row.label} />);
  } else if (node.agents.length === 1 && over) {
    const spec = node.agents[0];
    cols = [
      <AgentCard key="a" node={node} spec={spec} rows={[]} column />,
      <Ghost key="b" label={spec.label} />,
      <Ghost key="c" more />,
    ];
  } else if (node.agents.length) {
    cols = node.agents.map((spec, i) => <AgentCard key={i} node={node} spec={spec} rows={[]} column />);
  } else {
    cols = [<Ghost key="u" label={`${node.source} 里的任务`} />];
  }
  const counts = ran.length ? summarize(ran.map((r) => r.row)) : null;
  const perRow = dense ? 4 : 5;
  const head = (
    <span className="flex max-w-full items-center gap-1.5 rounded-full bg-[#f2f2f7] px-2.5 py-[3px] text-[11px] text-ink-3">
      <Split size={11} className="shrink-0 rotate-90" />
      <span className="shrink-0 font-medium text-ink-2">同时</span>
      <span className="min-w-0 truncate">{over ? <Overs hints={over} /> : `${cols.length} 个`}</span>
      {counts && <span className="shrink-0 text-ink-4">· {counts}</span>}
    </span>
  );
  if (cols.length > perRow) {
    return (
      <div className="flex w-full flex-col items-center">
        {head}
        <span aria-hidden className={`h-3 w-px ${LINE}`} />
        <div className="grid w-full gap-2 rounded-2xl border border-dashed border-[#d1d1d6] p-2" style={{ gridTemplateColumns: `repeat(${perRow}, minmax(0, 1fr))` }}>
          {cols}
        </div>
      </div>
    );
  }
  return (
    <div className="flex w-full flex-col items-center">
      {head}
      <span aria-hidden className={`h-3 w-px ${LINE}`} />
      <div className="flex w-full justify-center">
        {cols.map((col, i) => (
          <div key={i} className={`relative flex min-w-0 flex-1 basis-0 flex-col items-center px-1 ${dense ? "max-w-[176px]" : "max-w-[208px]"}`}>
            <Bus at="top" i={i} n={cols.length} />
            <span aria-hidden className={`h-3 w-px shrink-0 ${LINE}`} />
            {col}
            <span aria-hidden className={`h-3 w-px shrink-0 ${LINE}`} />
            <Bus at="bottom" i={i} n={cols.length} />
          </div>
        ))}
      </div>
    </div>
  );
}

/** 分叉 / 汇合的横线：第一列只画右半、最后一列只画左半，中间的画满。 */
function Bus({ at, i, n }: { at: "top" | "bottom"; i: number; n: number }) {
  if (n < 2) return null;
  return (
    <span
      aria-hidden
      className={`absolute h-px ${LINE} ${at === "top" ? "top-0" : "bottom-0"}`}
      style={{ left: i === 0 ? "50%" : 0, right: i === n - 1 ? "50%" : 0 }}
    />
  );
}

function Ghost({ label, more = false }: { label?: string; more?: boolean }) {
  return (
    <div className="flex h-full min-h-[52px] w-full flex-col justify-center rounded-xl border border-dashed border-[#d1d1d6] bg-[#fafafa] px-2.5 py-2">
      {more ? (
        <span className="text-center text-[11px] text-ink-4">
          <span className="font-mono text-[13px] font-semibold text-ink-3">× N</span>
          <br />
          跑时才知道几个
        </span>
      ) : (
        <span className="line-clamp-2 break-all font-mono text-[11.5px] font-semibold text-ink opacity-30">{label ? <Tpl text={label} /> : "…"}</span>
      )}
    </div>
  );
}

function summarize(rows: WorkflowAgentRow[]): string {
  const running = rows.filter((r) => r.status === "running").length;
  const done = rows.filter((r) => r.status === "completed").length;
  const failed = rows.filter((r) => r.status === "failed").length;
  return [running && `${running} 在跑`, done && `${done} 完成`, failed && `${failed} 失败`].filter(Boolean).join(" · ") || `${rows.length} 个`;
}

/** 对不上节点的子代理（label 运行时才定、或脚本没写 label）。 */
function Strays({ rows }: { rows: WorkflowAgentRow[] }) {
  return (
    <div className="mt-2 flex flex-col rounded-xl border border-dashed border-[#d1d1d6] px-1.5 py-1">
      <span className="px-1.5 pb-0.5 pt-1 text-[11px] text-ink-4">其它子代理</span>
      {rows.map((row) => (
        <RunRow key={row.agentId} row={row} />
      ))}
    </div>
  );
}

// ---- 出口、暂停、结束 ----

function ExitRow({ node, exit }: { node: FlowNode; exit: Exit }) {
  const { selected, onSelect } = useFlow();
  const isSelected = selected?.node === node;
  return (
    <div className="grid w-full grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center">
      <span />
      <button
        type="button"
        disabled={!onSelect}
        onClick={() => onSelect?.({ node })}
        title={exit.negated ? `${exit.cond}（不成立时）` : exit.cond}
        className={`motion-colors flex max-w-[248px] items-center gap-1.5 rounded-lg border bg-white px-2 py-1 text-[11.5px] text-ink-2 enabled:hover:border-[#c7c7cc] ${
          isSelected ? "border-accent" : "border-[#e5e5ea]"
        }`}
      >
        <Diamond size={11} className="shrink-0 text-ink-4" />
        <span className="min-w-0 truncate font-mono">{exit.cond}</span>
        {exit.negated && <span className="shrink-0 text-ink-4">不成立</span>}
      </button>
      <div className="flex min-w-0 items-center">
        <span aria-hidden className="w-4 shrink-0 border-t border-dashed border-[#c7c7cc]" />
        <ArrowRight size={11} className="-ml-1 mr-0.5 shrink-0 text-[#c7c7cc]" />
        <EndChip end={exit.end} file={exit.file} />
      </div>
    </div>
  );
}

function EndChip({ end, file }: { end: FlowNode; file: string | null }) {
  let tone = "border-[#e5e5ea] bg-[#f5f5f7] text-ink-2";
  let icon = <Flag size={11} />;
  let text = "结束";
  let detail = "";
  if (end.type === "gate") {
    tone = "border-[#ffd59a] bg-[#fff7e6] text-[#b25e00]";
    icon = end.gate === "await" ? <Hand size={11} /> : <CirclePause size={11} />;
    text = end.gate === "await" ? "交给用户" : "暂停";
    detail = end.message || end.kind;
  } else if (end.type === "finish") {
    tone = "border-[#c9ecd2] bg-[#f3fbf5] text-[#1d6b31]";
    icon = <CircleCheck size={11} />;
    text = "完成";
    detail = end.status.join(" / ") || end.text;
  } else if (end.type === "stop") {
    if (end.how !== "return") {
      tone = "border-[#ffd2cf] bg-[#fff1f0] text-[#c0392b]";
      icon = <OctagonX size={11} />;
      text = end.how === "exit" ? "exit() 报错" : "报错";
    }
    detail = end.text;
  }
  const title = [text, detail, file && `写 ${file}`].filter(Boolean).join(" · ");
  return (
    <span title={title} className={`flex min-w-0 items-center gap-1 rounded-lg border px-2 py-1 text-[11.5px] ${tone}`}>
      <span className="shrink-0">{icon}</span>
      <span className="shrink-0 font-medium">{text}</span>
      {detail && (
        <span className="min-w-0 truncate opacity-80">
          <Tpl text={detail} />
        </span>
      )}
    </span>
  );
}

function GateCard({ node }: { node: Extract<FlowNode, { type: "gate" }> }) {
  const { dense, selected, onSelect } = useFlow();
  return (
    <Card node={node} selected={selected?.node === node} onSelect={onSelect} dense={dense} tone="border-[#ffd59a] bg-[#fff9ec]">
      <span className="mt-px text-[#b25e00]">{node.gate === "await" ? <Hand size={14} /> : <CirclePause size={14} />}</span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="text-[12.5px] font-medium text-[#8a4b00]">{node.gate === "await" ? "交给用户（run 收尾）" : "暂停（run 收尾）"}</span>
        <span className="line-clamp-2 text-[11px] text-[#b25e00]/80">
          <Tpl text={node.message || node.kind} />
        </span>
      </span>
    </Card>
  );
}

function FinishCard({ node, file }: { node: Extract<FlowNode, { type: "finish" }>; file: string | null }) {
  const { dense, selected, onSelect, live } = useFlow();
  const done = live?.run.status === "completed";
  const keys = node.keys.filter((k) => k !== "status");
  return (
    <Card
      node={node}
      selected={selected?.node === node}
      onSelect={onSelect}
      dense={dense}
      tone={done ? "border-[#34c75999] bg-[#e9f8ed] shadow-[0_0_0_3px_rgba(52,199,89,0.12)]" : "border-[#c9ecd2] bg-[#f3fbf5]"}
    >
      <span className="mt-px text-[#248a3d]">
        <CircleCheck size={15} />
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex flex-wrap items-center gap-1.5">
          <span className="text-[12.5px] font-medium text-[#1d6b31]">完成</span>
          {node.status.map((s) => (
            <span key={s} className="rounded-full bg-white/80 px-1.5 py-px font-mono text-[10.5px] text-[#248a3d]">
              {s}
            </span>
          ))}
        </span>
        <span className="mt-0.5 line-clamp-2 break-words text-[11px] text-[#248a3d]/80">
          <Tpl text={[keys.length ? `交回 ${keys.join(" · ")}` : node.text, file && `写 ${file}`].filter(Boolean).join("　")} />
        </span>
      </span>
    </Card>
  );
}

function StopCard({ node }: { node: Extract<FlowNode, { type: "stop" }> }) {
  const { dense, selected, onSelect } = useFlow();
  const throwing = node.how !== "return";
  return (
    <Card
      node={node}
      selected={selected?.node === node}
      onSelect={onSelect}
      dense={dense}
      tone={throwing ? "border-[#ffd2cf] bg-[#fff5f4]" : "border-[#e5e5ea] bg-[#f7f7f9]"}
    >
      <span className={`mt-px ${throwing ? "text-[#ff3b30]" : "text-ink-3"}`}>{throwing ? <OctagonX size={14} /> : <Flag size={14} />}</span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className={`text-[12.5px] font-medium ${throwing ? "text-[#c0392b]" : "text-ink-2"}`}>
          {throwing ? "报错结束" : node.how === "exit" ? "exit()：Dock 里不可用，run 会失败" : "结束（return）"}
        </span>
        {node.text && (
          <span className="truncate font-mono text-[11px] text-ink-4">
            <Tpl text={node.text} />
          </span>
        )}
      </span>
    </Card>
  );
}

function FileChip({ node }: { node: Extract<FlowNode, { type: "file" }> }) {
  return (
    <span className="flex items-center gap-1 rounded-full border border-[#e5e5ea] bg-white px-2.5 py-[3px] text-[11px] text-ink-3">
      <FileText size={11} />
      {node.op === "write" ? "写" : "读"} <span className="font-mono">{node.name}</span>
    </span>
  );
}

/** 写在分支 / 循环里的 `phase()`：带上它在阶段轨里的序号。 */
function PhaseChip({ node }: { node: Extract<FlowNode, { type: "phase" }> }) {
  const { model, live } = useFlow();
  const no = isTemplated(node.title) ? null : model.phaseNo(node.title);
  const state = phaseState(node.title, model, live?.run ?? null);
  const tone =
    state === "current"
      ? "bg-accent text-white"
      : state === "done"
        ? "bg-[#e9f8ed] text-[#1d7a35]"
        : state === "skipped" || state === "pending"
          ? "bg-[#f2f2f7] text-ink-4"
          : "bg-[#0a84ff14] text-accent";
  return (
    <span className={`motion-colors flex items-center gap-1.5 rounded-full px-2.5 py-[3px] text-[11.5px] font-semibold ${tone}`}>
      {no && <span className="font-mono text-[10.5px] opacity-80">{no}</span>}
      进入 <Tpl text={node.title} />
    </span>
  );
}

// ---- 框 ----

function Box({
  node,
  icon,
  title,
  dashed = false,
  children,
}: {
  node: FlowNode;
  icon: ReactNode;
  title: ReactNode;
  dashed?: boolean;
  children: ReactNode;
}) {
  const { dense } = useFlow();
  return (
    <div
      className={`enter-fade flex w-full min-w-0 flex-col rounded-2xl border ${dashed ? "border-dashed border-[#d1d1d6] bg-[#fbfbfc]" : "border-[#e5e5ea] bg-[#fafafb]"} ${
        dense ? "px-2 pb-2 pt-1.5" : "px-3 pb-3 pt-2"
      }`}
      data-line={node.line ?? undefined}
    >
      <div className="flex min-w-0 items-center gap-1.5 text-[11.5px] text-ink-3">
        <span className="shrink-0 text-ink-4">{icon}</span>
        <span className="min-w-0 truncate">{title}</span>
      </div>
      {children}
    </div>
  );
}

function GuardBox({ node, guard }: { node: FlowNode; guard: Guard }) {
  return (
    <Box
      node={node}
      dashed
      icon={<Diamond size={11} />}
      title={
        <>
          仅当{" "}
          {guard.conds.map((c, i) => (
            <Fragment key={i}>
              {i > 0 && " 且 "}
              <Code text={c.text} />
              {c.negated && " 不成立"}
            </Fragment>
          ))}
        </>
      }
    >
      <div className="mt-1">
        <Steps nodes={guard.body} lead={false} />
      </div>
    </Box>
  );
}

function Lanes({ lanes }: { lanes: { title: string; nodes: FlowNode[] }[] }) {
  return (
    <div className="mt-2 grid gap-2" style={{ gridTemplateColumns: `repeat(${Math.min(lanes.length, 3)}, minmax(0, 1fr))` }}>
      {lanes.map((lane, i) => (
        <div key={i} className="flex min-w-0 flex-col rounded-xl bg-white/80 px-2 py-2">
          <span className="truncate text-[11px] font-medium text-ink-4" title={lane.title}>
            {lane.title}
          </span>
          {lane.nodes.length === 0 ? (
            <span className="mt-1 text-[11px] text-ink-5">不做什么，接着往下</span>
          ) : (
            <div className="mt-1">
              <Steps nodes={lane.nodes} lead={false} />
            </div>
          )}
        </div>
      ))}
    </div>
  );
}

function Card({
  node,
  selected,
  onSelect,
  dense,
  tone,
  children,
}: {
  node: FlowNode;
  selected: boolean;
  onSelect: ((selection: Selection) => void) | null;
  dense: boolean;
  tone: string;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      disabled={!onSelect}
      onClick={() => onSelect?.({ node })}
      className={`motion-colors enter-fade flex max-w-full items-start gap-2 rounded-xl border text-left ${tone} ${
        selected ? "ring-2 ring-accent/40" : ""
      } ${dense ? "w-[264px] px-2.5 py-2" : "w-[304px] px-3 py-2.5"}`}
    >
      {children}
    </button>
  );
}

// ---- 小件 ----

function Chip({ children, mono = false }: { children: ReactNode; mono?: boolean }) {
  return <span className={`rounded-md bg-[#f2f2f7] px-1.5 py-px text-[10.5px] text-ink-3 ${mono ? "font-mono" : ""}`}>{children}</span>;
}

function Code({ text }: { text: string }) {
  return (
    <span className="font-mono text-ink-2" title={text}>
      {text}
    </span>
  );
}

/** 几层循环：`items 里每个 item · 0 .. 3 里每个 v`。 */
export function Overs({ hints }: { hints: string[] }) {
  return (
    <>
      {hints.map((hint, i) => (
        <Fragment key={i}>
          {i > 0 && " · "}
          <Over hint={hint} />
        </Fragment>
      ))}
    </>
  );
}

/** `for q in questions` → 「questions 里每个 q 一个」；别的循环原样。 */
export function Over({ hint }: { hint: string }) {
  const parts = forParts(hint);
  if (!parts) return <span className="font-mono">{hint}</span>;
  return (
    <>
      <span className="font-mono text-ink-2">{parts[1]}</span> 里每个 <span className="font-mono text-ink-2">{parts[0]}</span> 一个
    </>
  );
}

/** 拼出来的文字：`{表达式}` 是运行时才知道的值，标成占位。 */
export function Tpl({ text }: { text: string }) {
  const parts = text.split(/(\{[^{}]*\})/);
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 ? (
          <span key={i} className="rounded bg-[#0a84ff14] px-[3px] font-mono text-[0.92em] text-accent">
            {part.slice(1, -1)}
          </span>
        ) : (
          <Fragment key={i}>{part}</Fragment>
        ),
      )}
    </>
  );
}
