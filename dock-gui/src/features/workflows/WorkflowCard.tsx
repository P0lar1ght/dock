// 对话流里的工作流卡（`workflow` 工具）。回答两件事：到哪了、得出了什么。
// - 在跑：做完的步骤一行一句结论，正在走的展开成一人一行，没到的合成一句「接下来」。
// - 跑完：结果放最前面，过程收在「看过程」里。
// 分步在 dock-core 的 workflowSteps；它会做什么（流程图）在右侧面板 FlowPanel。
//
// run 只在 Dock 内存里（`workflow/updated` / `workflow/list`）：找不到（Dock 重启过、旧会话、
// `validate_only`）就不画，工具卡本身还在。

import { useState, type ReactNode } from "react";
import { ChevronRight, CircleAlert, CircleCheck, CircleX, Square, Workflow } from "lucide-react";
import {
  codeReviewOf,
  currentActivity,
  workflowElapsedMs,
  workflowForToolCall,
  workflowSteps,
  type CodeReview,
  type ReviewSeverity,
  type Subagent,
  type WorkflowAgentRow,
  type WorkflowRun,
  type WorkflowStep,
} from "dock-core";
import { useDockStore, useSubagents, useWorkflows } from "../../dock/store";
import { Markdown } from "../../components/Markdown";
import { activityText, clock, useNow } from "../../components/SubagentCard";
import { statusWord } from "../../components/workflow/model";
import { useFeatureHost } from "../registry";

export function WorkflowCard({ threadId, toolCallId }: { threadId: string; toolCallId: string }) {
  const run = workflowForToolCall(useWorkflows(threadId), toolCallId);
  if (!run) return null;
  return <RunCard run={run} threadId={threadId} />;
}

/** 名字后面的一个词：在跑和顺利跑完的不写。 */
function outcomeWord(run: WorkflowRun): { text: string; tone: string } | null {
  if (run.status === "failed") return { text: "失败", tone: "text-[#c0392b]" };
  if (run.status === "paused") return { text: "停下了", tone: "text-[#b25e00]" };
  if (run.status === "cancelled") return { text: "已停止", tone: "text-[#8e8e93]" };
  const word = run.resultView?.status ? statusWord(run.resultView.status) : null;
  if (word?.tone === "bad") return { text: word.text, tone: "text-[#c0392b]" };
  return word?.text === "部分完成" ? { text: word.text, tone: "text-[#b25e00]" } : null;
}

function RunCard({ run, threadId }: { run: WorkflowRun; threadId: string }) {
  const store = useDockStore();
  const running = run.status === "running";
  const now = useNow(running);
  const [open, setOpen] = useState<boolean | null>(null);
  const expanded = open ?? running;
  const steps = workflowSteps(run, now);
  const word = outcomeWord(run);
  const bad = run.status === "failed" || (run.status === "completed" && word?.tone === "text-[#c0392b]");
  const toggle = () => setOpen(!expanded);
  const walked = steps.filter((s) => s.state !== "skipped" && s.state !== "pending").length;

  return (
    <div className="md-surface enter-fade @container mt-1 flex w-full shrink-0 flex-col rounded-[12px] border border-[#e5e5ea] bg-[#f5f5f7] px-3.5 py-3">
      <div className="flex items-center gap-2.5">
        <button type="button" onClick={toggle} aria-expanded={expanded} className="flex min-w-0 flex-1 items-center gap-2.5 text-left">
          <span
            className={`flex size-[26px] shrink-0 items-center justify-center rounded-lg ${bad ? "bg-[#fef2f2] text-[#ff3b30]" : "bg-[#e8e8ec] text-[#1c1c1e]"} ${running ? "breathe" : ""}`}
          >
            <Workflow size={14} />
          </span>
          <span className="max-w-[45%] shrink-0 truncate text-[13px] font-semibold text-[#1c1c1e]" title={run.name}>
            {run.title ?? run.name}
          </span>
          {word && <span className={`shrink-0 text-[12px] font-medium ${word.tone}`}>{word.text}</span>}
          <span className="min-w-0 truncate text-[13px] text-[#636366]">{run.description}</span>
        </button>
        {running && steps.length > 1 && <Progress steps={steps} />}
        <span className={`shrink-0 font-mono text-[11px] tabular-nums ${running ? "font-medium text-accent" : "text-[#8e8e93]"}`}>{clock(workflowElapsedMs(run, now))}</span>
        {running && (
          <button
            type="button"
            aria-label="停止工作流"
            title="停止工作流（连同它派的子代理）"
            onClick={() => void store.stopWorkflow(threadId, run.runId)}
            className="motion-colors flex size-5 shrink-0 items-center justify-center rounded text-[#8e8e93] hover:bg-hover hover:text-[#ff3b30]"
          >
            <Square size={10} fill="currentColor" />
          </button>
        )}
        <button
          type="button"
          aria-label={expanded ? "收起过程" : "展开过程"}
          onClick={toggle}
          className="motion-colors -ml-1 -mr-1 flex size-5 shrink-0 items-center justify-center rounded text-[#8e8e93] hover:bg-hover"
        >
          <ChevronRight size={13} className="rotate-open" data-open={expanded} />
        </button>
      </div>

      {!running && (
        <div className="mt-2 flex flex-col gap-2 pl-9">
          <Result run={run} threadId={threadId} steps={steps} />
          <Actions run={run} threadId={threadId}>
            {walked > 0 && (
              <button type="button" onClick={toggle} className="text-[#636366] hover:text-ink hover:underline">
                {expanded ? "收起过程" : `看过程：${walked} 步${run.agents.length ? `，${run.agents.length} 个子代理` : ""}`}
              </button>
            )}
          </Actions>
        </div>
      )}

      <div className="fold" data-open={expanded} aria-hidden={!expanded} inert={!expanded}>
        <div>
          <Steps run={run} steps={steps} threadId={threadId} now={now} />
        </div>
      </div>
    </div>
  );
}

/** 头一行的几小段：做完的绿、正在走的按子代理完成数填、停住的红。 */
function Progress({ steps }: { steps: WorkflowStep[] }) {
  const named = steps.filter((s) => s.title !== null);
  const at = named.findIndex((s) => s.state === "current");
  return (
    <span role="img" aria-label={`共 ${named.length} 步，正在第 ${at + 1} 步`} className="flex shrink-0 gap-[3px] @max-[420px]:hidden">
      {named.map((step) => {
        const ended = step.agents.filter((a) => a.status !== "running").length;
        const part = step.state === "done" ? 1 : step.state === "current" ? Math.max(0.12, step.agents.length ? ended / step.agents.length : 0) : 0;
        return (
          <span key={step.title} className="relative h-1 w-5 overflow-hidden rounded-full bg-[#dcdce1]">
            <span
              className={`absolute inset-0 origin-left transition-transform duration-[var(--dur-base)] ease-[var(--ease-out)] ${step.state === "current" ? "bg-accent" : "bg-[#34c759]"}`}
              style={{ transform: `scaleX(${part})` }}
            />
          </span>
        );
      })}
    </span>
  );
}

// ---- 过程 ----

/** 跑完再看时，子代理不多就全摊开；多了只摊出过事的那几步。 */
const SHOW_ALL_AGENTS = 12;

function Steps({ run, steps, threadId, now }: { run: WorkflowRun; steps: WorkflowStep[]; threadId: string; now: number }) {
  const subs = useSubagents(threadId).byId;
  const [toggled, setToggled] = useState<Record<string, boolean>>({});
  const running = run.status === "running";
  const ahead = steps.filter((s) => s.state === "pending");
  // 后面还有走过的是「跳过」，后面全没走的是「没走到」（提前结束、停在半路）。
  const last = steps.map((s) => s.title !== null && s.state !== "skipped" && s.state !== "pending").lastIndexOf(true);
  const passed = steps.filter((s, i) => s.state === "skipped" && i < last);
  const missed = steps.filter((s, i) => s.state === "skipped" && i > last);
  const shown = steps.filter((s) => s.state !== "pending" && s.state !== "skipped");
  const names = (list: WorkflowStep[]) => list.map((s) => s.title).join("、");
  const latest = run.logs[run.logs.length - 1];
  return (
    <div className="flex flex-col pt-2.5">
      {shown.map((step) => {
        const key = step.title ?? "";
        const failed = step.agents.some((a) => a.status === "failed");
        const open = toggled[key] ?? (running ? step.state === "current" : failed || run.agents.length <= SHOW_ALL_AGENTS);
        return (
          <StepView
            key={key}
            step={step}
            failed={failed}
            open={open && step.agents.length > 0}
            onToggle={step.agents.length ? () => setToggled((t) => ({ ...t, [key]: !open })) : null}
          >
            {step.agents.map((row) => (
              <AgentRow key={row.agentId} row={row} sub={subs[row.agentId] ?? null} now={now} threadId={threadId} />
            ))}
          </StepView>
        );
      })}
      {/* 脚本没分步、还没派人：只有日志能说明在干什么。 */}
      {!shown.length && <Line mark={<Dot live={running} />}>{latest ?? (running ? "正在准备" : "没走到任何一步")}</Line>}
      {passed.length > 0 && <Line mark={<Dot />}>跳过了：{names(passed)}</Line>}
      {ahead.length > 0 && <Line mark={<Dot />}>接下来：{names(ahead)}</Line>}
      {missed.length > 0 && <Line mark={<Dot />}>没走到：{names(missed)}</Line>}
    </div>
  );
}

/** 这一步正在做什么 / 得出了什么。 */
function stepText(step: WorkflowStep): string {
  const live = step.agents.filter((a) => a.status === "running").length;
  const ended = step.agents.length - live;
  if (step.state === "current") {
    if (step.agents.length > 1) return [live > 1 ? `${live} 个同时在跑` : live ? "还有 1 个在跑" : "", ended ? `${ended} 个已结束` : ""].filter(Boolean).join("，");
    return live ? "" : (step.note ?? step.detail);
  }
  if (step.note) return step.note;
  const failed = step.agents.filter((a) => a.status === "failed").length;
  if (step.agents.length) return `${step.agents.length} 个子代理${failed ? `，${failed} 个没跑成` : ""}`;
  return step.detail;
}

function StepView({ step, failed, open, onToggle, children }: { step: WorkflowStep; failed: boolean; open: boolean; onToggle: (() => void) | null; children: ReactNode }) {
  const mark =
    step.state === "current" ? (
      <Dot live />
    ) : step.state === "stopped" ? (
      <CircleX size={16} className="text-[#ff3b30]" />
    ) : failed ? (
      <CircleAlert size={16} className="text-[#ff9f0a]" aria-label="有子代理没跑成" />
    ) : (
      <CircleCheck size={16} className="text-[#34c759]" />
    );
  const text = stepText(step);
  return (
    <div className="flex flex-col">
      <button
        type="button"
        disabled={!onToggle}
        aria-expanded={onToggle ? open : undefined}
        onClick={onToggle ?? undefined}
        className="grid min-h-7 w-full grid-cols-[26px_minmax(0,1fr)_auto] items-center gap-x-2.5 text-left"
      >
        <span className="flex justify-center">{mark}</span>
        <span className="flex min-w-0 items-baseline gap-2 text-[13px]">
          <span className="max-w-[50%] shrink-0 truncate font-semibold text-[#1c1c1e]">{step.title ?? "其它"}</span>
          <span className="min-w-0 truncate text-[#636366]" title={text}>
            {step.state === "stopped" && !text ? "停在这里" : text}
          </span>
        </span>
        {step.durationMs !== null && (
          <span className={`font-mono text-[11px] tabular-nums ${step.state === "current" ? "font-medium text-accent" : "text-[#8e8e93]"}`}>{clock(step.durationMs)}</span>
        )}
      </button>
      <div className="fold" data-open={open} aria-hidden={!open} inert={!open}>
        <div>
          <div className="mb-1.5 ml-9 mt-0.5 flex flex-col divide-y divide-[#f0f0f2] overflow-hidden rounded-[10px] border border-[#e8e8ec] bg-white">{children}</div>
        </div>
      </div>
    </div>
  );
}

function Line({ mark, children }: { mark: ReactNode; children: ReactNode }) {
  return (
    <div className="grid min-h-7 grid-cols-[26px_minmax(0,1fr)] items-center gap-x-2.5 text-[13px] text-[#8e8e93]">
      <span className="flex justify-center">{mark}</span>
      <span className="min-w-0 truncate">{children}</span>
    </div>
  );
}

function Dot({ live = false, small = false }: { live?: boolean; small?: boolean }) {
  if (!live) return <span className="size-[7px] rounded-full border-[1.5px] border-[#c7c7cc]" />;
  return (
    <span className={`flex items-center justify-center rounded-full bg-accent/15 ${small ? "size-3.5" : "size-4"}`}>
      <span className={`breathe rounded-full bg-accent ${small ? "size-[7px]" : "size-2"}`} />
    </span>
  );
}

/** 一个子代理一行：在做什么、进展或结果、用时。点开在右侧看它的过程。 */
function AgentRow({ row, sub, now, threadId }: { row: WorkflowAgentRow; sub: Subagent | null; now: number; threadId: string }) {
  const store = useDockStore();
  const running = row.status === "running";
  const failed = row.status === "failed";
  const elapsed = sub && running && sub.info.startedAt > 0 ? now - sub.info.startedAt : row.durationMs;
  const report = row.latestReport?.trim().split("\n")[0] || null;
  const text = running
    ? sub
      ? activityText(currentActivity(sub), true)
      : "运行中"
    : failed
      ? (report ?? "没跑成")
      : row.status === "cancelled"
        ? "已取消"
        : (row.outcome ?? report ?? "完成");
  const what = row.title ?? (row.label || "子代理");
  return (
    <button
      type="button"
      disabled={!sub}
      onClick={() => sub && store.openSubagent(threadId, row.agentId)}
      title={[row.title && row.label, what, sub && "点开看过程"].filter(Boolean).join("\n")}
      className="motion-colors grid w-full grid-cols-[14px_minmax(0,1.15fr)_minmax(0,1fr)_auto] items-center gap-x-2.5 px-3 py-[7px] text-left enabled:hover:bg-[#f7f9ff] @max-[420px]:grid-cols-[14px_minmax(0,1fr)_auto]"
    >
      {running ? (
        <Dot live small />
      ) : failed ? (
        <CircleX size={14} className="text-[#ff3b30]" />
      ) : row.status === "cancelled" ? (
        <Dot />
      ) : (
        <CircleCheck size={14} className="text-[#34c759]" />
      )}
      <span className="truncate text-[13px] text-[#1c1c1e]">{what}</span>
      <span className={`truncate text-[12px] @max-[420px]:order-last @max-[420px]:col-start-2 @max-[420px]:col-end-4 ${failed ? "text-[#c0392b]" : "text-[#8e8e93]"}`}>{text}</span>
      <span className={`text-right font-mono text-[11px] tabular-nums ${running ? "font-medium text-accent" : "text-[#8e8e93]"}`}>{clock(elapsed)}</span>
    </button>
  );
}

// ---- 结果 ----

const SEVERITY: Record<ReviewSeverity, { text: string; tone: string }> = {
  critical: { text: "严重", tone: "bg-[#fff1f0] text-[#c0392b]" },
  high: { text: "高", tone: "bg-[#fff1f0] text-[#c0392b]" },
  medium: { text: "中", tone: "bg-[#fff7e6] text-[#b25e00]" },
  low: { text: "低", tone: "bg-[#f0f0f2] text-[#636366]" },
};
/** 卡上先列这么多条，其余到批注面板看。 */
const MAX_FINDINGS = 5;
/** 正文短于这些就全摆出来，不给「展开」。 */
const SHORT_REPORT = { chars: 260, lines: 6 };

function Result({ run, threadId, steps }: { run: WorkflowRun; threadId: string; steps: WorkflowStep[] }) {
  if (run.status === "cancelled") return null;
  if (run.status !== "completed") {
    const at = steps.find((s) => s.state === "stopped")?.title;
    return (
      <p className={`whitespace-pre-wrap break-words text-[13px] leading-relaxed ${run.status === "paused" ? "text-[#b25e00]" : "text-[#c0392b]"}`}>
        {at && `停在「${at}」：`}
        {run.error || "工作流出错了，Dock 没给原因。"}
      </p>
    );
  }
  const review = codeReviewOf(run);
  if (review && review.findings.length > 0) return <Findings review={review} run={run} />;
  const view = run.resultView;
  const text = view?.report ?? (view?.summary ? null : run.result);
  return (
    <>
      {view?.summary && <p className={`break-words text-[#1c1c1e] ${text ? "text-[14px] font-semibold" : "text-[13px] leading-relaxed"}`}>{view.summary}</p>}
      {text && <Report text={text} markdown={!!view?.report} key={`${threadId}-${run.runId}`} />}
    </>
  );
}

function Report({ text, markdown }: { text: string; markdown: boolean }) {
  const [full, setFull] = useState(false);
  const long = text.length > SHORT_REPORT.chars || text.trim().split("\n").length > SHORT_REPORT.lines;
  const folded = long && !full;
  return (
    <div className="flex flex-col gap-1">
      <div className={folded ? "max-h-[124px] overflow-hidden [mask-image:linear-gradient(to_bottom,#000_calc(100%-48px),transparent)]" : long ? "thin-scroll max-h-[420px] overflow-auto" : ""}>
        {markdown ? <Markdown text={text} size="view" /> : <p className="whitespace-pre-wrap break-words text-[13px] leading-relaxed text-ink-2">{text}</p>}
      </div>
      {long && (
        <button type="button" onClick={() => setFull((f) => !f)} className="w-fit text-[12px] font-medium text-accent hover:underline">
          {full ? "收起" : "展开全文"}
        </button>
      )}
    </div>
  );
}

/** code-review：先说几个问题，再逐条列出来，点一条去改动上看。 */
function Findings({ review, run }: { review: CodeReview; run: WorkflowRun }) {
  const host = useFeatureHost();
  const { findings } = review;
  const counts = (Object.keys(SEVERITY) as ReviewSeverity[]).flatMap((level) => {
    const n = findings.filter((f) => f.severity === level).length;
    return n ? [`${n} 个${SEVERITY[level].text}`] : [];
  });
  const more = findings.length - MAX_FINDINGS;
  const openReview = () => host.openPanel(`review:${run.runId}`);
  return (
    <>
      <p className="text-[14px] font-semibold text-[#1c1c1e]">
        {findings.length} 个问题{counts.length > 1 ? `：${counts.join("，")}` : ""}
      </p>
      <div className="flex flex-col divide-y divide-[#f0f0f2] overflow-hidden rounded-[10px] border border-[#e8e8ec] bg-white">
        {findings.slice(0, MAX_FINDINGS).map((f, i) => (
          <button
            key={i}
            type="button"
            onClick={openReview}
            title={f.detail}
            className="motion-colors grid grid-cols-[32px_minmax(0,1fr)_minmax(0,auto)] items-center gap-x-2.5 px-3 py-[7px] text-left hover:bg-[#f7f9ff] @max-[420px]:grid-cols-[32px_minmax(0,1fr)]"
          >
            <span className={`justify-self-start whitespace-nowrap rounded-[5px] px-1.5 py-px text-[11px] ${SEVERITY[f.severity].tone}`}>{SEVERITY[f.severity].text}</span>
            <span className="truncate text-[13px] text-[#1c1c1e]">{f.title}</span>
            <span className="truncate font-mono text-[11.5px] text-[#8e8e93] @max-[420px]:col-start-2">
              {f.file.split("/").pop()}
              {f.line > 0 && `:${f.line}`}
            </span>
          </button>
        ))}
        {more > 0 && (
          <button type="button" onClick={openReview} className="motion-colors px-3 py-[7px] text-left text-[12px] text-accent hover:bg-[#f7f9ff]">
            还有 {more} 个
          </button>
        )}
      </div>
    </>
  );
}

/** 结果下面的一行入口。 */
function Actions({ run, threadId, children }: { run: WorkflowRun; threadId: string; children: ReactNode }) {
  const store = useDockStore();
  const host = useFeatureHost();
  const review = codeReviewOf(run);
  const path = run.resultView?.path;
  const link = "font-medium text-accent hover:underline";
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[12px]">
      {review && review.findings.length > 0 && (
        <button type="button" onClick={() => host.openPanel(`review:${run.runId}`)} className={link}>
          在改动上看批注
        </button>
      )}
      {path && (
        <button type="button" title={path} onClick={() => store.openFile(threadId, { path, line: null })} className={link}>
          打开 {path.split("/").pop()}
        </button>
      )}
      {children}
      <button type="button" onClick={() => host.openPanel(`flow:${run.runId}`)} className="text-[#636366] hover:text-ink hover:underline">
        看流程
      </button>
    </div>
  );
}
