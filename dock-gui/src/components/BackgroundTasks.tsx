// 输入框上面的后台任务条：这个会话在后台跑着的子代理、后台 bash、monitor。
// 形态同 GoalBar（贴在输入框上沿的一块，底边压在输入框后面），没有单独的 Wonder 设计稿。
//
// - 收起：一行「后台任务 · 2 个在跑」+ 最近一条在跑的在做什么。
// - 展开：在跑的一行一个（图标、名字、此刻进展、用时、停止）；后台命令点「输出」就地看
//   实时输出（在跑时每秒取一次 `job/output`），子代理点「打开」在右侧面板看它。
//   已经结束的收在「历史」里。
// 任务和子代理都只活在 Dock 的内存里：Dock 重启后历史就没了（子代理只在盘上的照常在侧栏）。

import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { Bot, ChevronDown, Eye, Layers, PanelRight, Square, SquareTerminal } from "lucide-react";
import {
  currentActivity,
  elapsedMs,
  isJobActive,
  jobElapsedMs,
  jobTitle,
  subagentHandle,
  type JobInfo,
  type Subagent,
  type SubagentsState,
} from "dock-core";
import { useJobs, useSubagents, useDockStore } from "../dock/store";
import { activityText, clock, SETTLED_LABEL, useNow } from "./SubagentCard";

/** 历史里最多列几条（新的在前）。 */
const HISTORY_LIMIT = 20;
/** 看输出时，在跑的任务多久取一次。 */
const POLL_MS = 1000;
/** 有在跑的后台命令时，多久重拉一次列表（最后一行只在 `job/list` 里跟着走）。 */
const LIST_POLL_MS = 2000;

type Row = { kind: "job"; job: JobInfo } | { kind: "agent"; sub: Subagent };

export function BackgroundTasks({ threadId }: { threadId: string }) {
  const store = useDockStore();
  const jobs = useJobs(threadId);
  const subagents = useSubagents(threadId);
  const [open, setOpen] = useState(false);
  const [showHistory, setShowHistory] = useState(false);
  const [viewing, setViewing] = useState<string | null>(null);

  const rows: Row[] = [
    ...jobs.order.map((id) => ({ kind: "job" as const, job: jobs.byId[id] })),
    ...subagents.order
      .map((id) => subagents.byId[id])
      // 只在盘上的（Dock 重启前、会话关过的）不算这次的后台任务，它们在侧栏和子代理面板里。
      .filter((sub) => !sub.info.persisted)
      .map((sub) => ({ kind: "agent" as const, sub })),
  ].sort((a, b) => startedAt(a) - startedAt(b));
  const running = rows.filter(isActive);
  const history = rows
    .filter((r) => !isActive(r))
    .sort((a, b) => endedAt(b) - endedAt(a))
    .slice(0, HISTORY_LIMIT);
  const now = useNow(running.length > 0);
  const liveJobs = running.some((r) => r.kind === "job");
  useEffect(() => {
    if (!liveJobs) return;
    const t = window.setInterval(() => void store.refreshJobs(threadId), LIST_POLL_MS);
    return () => window.clearInterval(t);
  }, [threadId, liveJobs]);

  if (rows.length === 0) return null;
  const latest = running[running.length - 1];

  return (
    <div className="md-surface enter-up mx-8 -mb-4 flex shrink-0 flex-col rounded-t-[16px] border border-b-0 border-line-strong bg-[#f5f5f7] px-3.5 pb-4">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="flex h-10 min-w-0 items-center gap-2 text-left"
      >
        <Layers size={16} className={`shrink-0 ${running.length ? "text-accent" : "text-ink-4"}`} />
        <span className="shrink-0 text-[13px] font-semibold text-ink">后台任务</span>
        <span className="shrink-0 text-[13px] text-ink-4">
          {running.length ? (
            <>
              · <span className="shimmer-text">{running.length} 个在跑</span>
            </>
          ) : (
            "· 都结束了"
          )}
        </span>
        {!open && latest && (
          <span className="min-w-0 truncate text-[13px] text-ink-3">{rowDoing(latest, subagents)}</span>
        )}
        <ChevronDown
          size={14}
          className="ml-auto shrink-0 text-ink-4 transition-transform duration-[var(--dur-base)]"
          style={{ transform: open ? "rotate(180deg)" : undefined }}
        />
      </button>
      <div className="fold" data-open={open}>
        <div>
          <div className="thin-scroll flex max-h-[360px] flex-col gap-1 overflow-auto pb-1">
            {running.map((r) => (
              <TaskRow
                key={rowKey(r)}
                row={r}
                threadId={threadId}
                subagents={subagents}
                now={now}
                viewing={viewing === rowKey(r)}
                onView={() => setViewing((v) => (v === rowKey(r) ? null : rowKey(r)))}
              />
            ))}
            {running.length === 0 && <div className="px-1 py-1 text-[12px] text-ink-4">现在没有在跑的后台任务。</div>}
            {history.length > 0 && (
              <button
                type="button"
                onClick={() => setShowHistory((v) => !v)}
                aria-expanded={showHistory}
                className="motion-colors mt-1 flex items-center gap-1 px-1 text-left text-[12px] text-ink-4 hover:text-ink-2"
              >
                历史 · {history.length}
                <ChevronDown
                  size={12}
                  className="transition-transform duration-[var(--dur-base)]"
                  style={{ transform: showHistory ? "rotate(180deg)" : undefined }}
                />
              </button>
            )}
            {showHistory &&
              history.map((r) => (
                <TaskRow
                  key={rowKey(r)}
                  row={r}
                  threadId={threadId}
                  subagents={subagents}
                  now={now}
                  viewing={viewing === rowKey(r)}
                  onView={() => setViewing((v) => (v === rowKey(r) ? null : rowKey(r)))}
                />
              ))}
          </div>
        </div>
      </div>
    </div>
  );
}

function TaskRow({
  row,
  threadId,
  subagents,
  now,
  viewing,
  onView,
}: {
  row: Row;
  threadId: string;
  subagents: SubagentsState;
  now: number;
  viewing: boolean;
  onView: () => void;
}) {
  const store = useDockStore();
  const active = isActive(row);
  const Icon = row.kind === "agent" ? Bot : row.job.kind === "monitor" ? Eye : SquareTerminal;
  const title =
    row.kind === "agent" ? `${subagentHandle(subagents, row.sub.info.agentId)} · ${row.sub.info.description}` : jobTitle(row.job);
  const elapsed = row.kind === "agent" ? elapsedMs(row.sub, now) : jobElapsedMs(row.job, now);
  const stop = () =>
    row.kind === "agent" ? store.stopSubagent(threadId, row.sub.info.agentId) : store.killJob(threadId, row.job.jobId);
  return (
    <div className="enter-fade flex min-w-0 flex-col rounded-[10px] bg-white px-2.5 py-1.5">
      <div className="flex min-w-0 items-center gap-2">
        <Icon size={14} className={`shrink-0 ${active ? "text-accent" : "text-ink-4"}`} />
        <div className="flex min-w-0 flex-1 flex-col">
          <span className="truncate text-[13px] text-ink" title={row.kind === "job" ? row.job.command : undefined}>
            {title}
          </span>
          <span className="truncate text-[11.5px] text-ink-4">{rowDoing(row, subagents)}</span>
        </div>
        {!active && <EndBadge row={row} />}
        <span className="shrink-0 text-[12px] tabular-nums text-ink-4">{clock(elapsed)}</span>
        {row.kind === "job" ? (
          <RowButton onClick={onView} pressed={viewing} title="看这条命令的输出">
            输出
          </RowButton>
        ) : (
          <RowButton onClick={() => store.openSubagent(threadId, row.sub.info.agentId)} title="在右侧面板打开它">
            <PanelRight size={12} />
            打开
          </RowButton>
        )}
        {active && (
          <RowButton onClick={stop} title={row.kind === "agent" ? "收掉这个子代理" : "停下这条命令"} danger>
            <Square size={10} />
            停止
          </RowButton>
        )}
      </div>
      {row.kind === "job" && (
        <div className="fold" data-open={viewing}>
          <div>{viewing && <JobOutput threadId={threadId} job={row.job} />}</div>
        </div>
      )}
    </div>
  );
}

/** 一条后台命令的输出：在跑时每秒取一次，贴着底部滚。 */
function JobOutput({ threadId, job }: { threadId: string; job: JobInfo }) {
  const store = useDockStore();
  const [text, setText] = useState<string | null>(null);
  const [truncated, setTruncated] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const box = useRef<HTMLPreElement>(null);
  const stick = useRef(true);
  const active = isJobActive(job);

  useEffect(() => {
    let cancelled = false;
    const load = () =>
      store
        .jobOutput(threadId, job.jobId)
        .then((r) => {
          if (cancelled) return;
          setText(r.output);
          setTruncated(r.truncated);
          setError(null);
        })
        .catch((e: unknown) => !cancelled && setError(String(e)));
    void load();
    // 结束了取最后一次（结束那一刻的输出）就够，不再轮询。
    const t = active ? window.setInterval(load, POLL_MS) : undefined;
    return () => {
      cancelled = true;
      if (t) window.clearInterval(t);
    };
  }, [threadId, job.jobId, active]);

  useLayoutEffect(() => {
    const el = box.current;
    if (el && stick.current) el.scrollTop = el.scrollHeight;
  }, [text]);

  return (
    <div className="mt-1.5 flex flex-col gap-1">
      <div className="truncate font-mono text-[11px] text-ink-4" title={job.command}>
        $ {job.command}
      </div>
      <pre
        ref={box}
        onScroll={() => {
          const el = box.current;
          if (el) stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
        className="thin-scroll max-h-[240px] min-h-[48px] overflow-auto whitespace-pre-wrap break-words rounded-[8px] border border-[#e5e5ea] bg-[#fafafa] px-2.5 py-2 font-mono text-[11.5px] leading-relaxed text-ink-2 select-text"
      >
        {error ? `取不到输出：${error}` : text === null ? "正在读取输出…" : text || "（还没有输出）"}
      </pre>
      {truncated && <span className="text-[11px] text-ink-4">输出太长，只显示结尾一段。</span>}
    </div>
  );
}

function EndBadge({ row }: { row: Row }) {
  const [text, tone] = endOf(row);
  const color = tone === "red" ? "bg-[#fef2f2] text-[#c0392b]" : tone === "green" ? "bg-[#eaf8ee] text-[#248a3d]" : "bg-fill text-ink-4";
  return <span className={`shrink-0 rounded-full px-1.5 py-px text-[11px] ${color}`}>{text}</span>;
}

function RowButton({
  children,
  onClick,
  title,
  pressed,
  danger,
}: {
  children: ReactNode;
  onClick: () => void;
  title: string;
  pressed?: boolean;
  danger?: boolean;
}) {
  const tone = danger
    ? "text-[#c0392b] hover:bg-[#fef2f2]"
    : pressed
      ? "bg-[#0a84ff1a] text-accent"
      : "text-ink-3 hover:bg-hover hover:text-ink";
  return (
    <button
      type="button"
      title={title}
      aria-pressed={pressed}
      onClick={onClick}
      className={`motion-colors flex h-6 shrink-0 items-center gap-1 rounded-md px-1.5 text-[12px] active:scale-95 ${tone}`}
    >
      {children}
    </button>
  );
}

// ---- 一行的取值 ----

function rowKey(r: Row): string {
  return r.kind === "job" ? r.job.jobId : r.sub.info.agentId;
}

function isActive(r: Row): boolean {
  return r.kind === "job" ? isJobActive(r.job) : r.sub.info.status === "running";
}

function startedAt(r: Row): number {
  return r.kind === "job" ? r.job.startedAt : r.sub.info.startedAt;
}

function endedAt(r: Row): number {
  if (r.kind === "job") return r.job.endedAt ?? r.job.startedAt;
  return r.sub.info.startedAt + r.sub.info.durationMs;
}

/** 此刻在做什么 / 怎么结束的那一行小字。 */
function rowDoing(r: Row, subagents: SubagentsState): string {
  if (r.kind === "agent") {
    if (r.sub.info.status === "running") return activityText(currentActivity(r.sub));
    return r.sub.info.output.split("\n").find((l) => l.trim()) ?? SETTLED_LABEL[r.sub.info.status] ?? "";
  }
  const by = r.job.agentId ? `${subagentHandle(subagents, r.job.agentId)} 起的 · ` : "";
  const kind = r.job.kind === "monitor" ? "监视 · " : "";
  return `${by}${kind}${r.job.lastLine || (isJobActive(r.job) ? "还没有输出" : "没有输出")}`;
}

function endOf(r: Row): [string, "green" | "red" | "gray"] {
  if (r.kind === "agent") {
    const s = r.sub.info.status;
    return [SETTLED_LABEL[s] ?? s, s === "failed" ? "red" : s === "cancelled" ? "gray" : "green"];
  }
  switch (r.job.status) {
    case "completed":
      return ["完成", "green"];
    case "killed":
      return ["已停止", "gray"];
    case "expired":
      return ["到时停下", "gray"];
    default:
      return [r.job.exitCode !== null ? `失败 · exit ${r.job.exitCode}` : "失败", "red"];
  }
}
