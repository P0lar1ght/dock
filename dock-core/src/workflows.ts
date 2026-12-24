// 一个线程起的工作流 run（`workflow/updated` / `workflow/list`）。纯函数、不可变更新。
//
// run 只活在 Dock 的内存里：Dock 重启后 `workflow/list` 是空的，客户端只剩对话流里
// 那次 `workflow` 调用和收尾卡。run 派的子代理照常在 `subagents.ts` 里（`toolCallId`
// 为 `null`），按 `agents[].agentId` 对上。

import type { DockEvent, WorkflowAgentRow, WorkflowRun } from './events.ts';
import { parseWorkflowRun } from './events.ts';

export interface WorkflowsState {
  byId: Record<string, WorkflowRun>;
  /** 先起的在前。 */
  order: string[];
}

export const EMPTY_WORKFLOWS: WorkflowsState = { byId: {}, order: [] };

/** `workflow/list` 的结果铺底。 */
export function seedWorkflows(state: WorkflowsState, runs: readonly Record<string, unknown>[]): WorkflowsState {
  let next = state;
  for (const raw of runs) {
    const run = parseWorkflowRun(raw);
    if (run) next = put(next, run);
  }
  return next;
}

/** 实时推送。不是工作流的事件原样返回。 */
export function reduceWorkflows(state: WorkflowsState, event: DockEvent): WorkflowsState {
  return event.method === 'workflow/updated' ? put(state, event.run) : state;
}

// ---- 查询 ----

/** 起它的那次 `workflow` 调用对应的 run。 */
export function workflowForToolCall(state: WorkflowsState, toolCallId: string): WorkflowRun | null {
  for (const id of state.order) {
    const run = state.byId[id];
    if (run.toolCallId === toolCallId) return run;
  }
  return null;
}

/** 派了 `agentId` 这个子代理的 run。 */
export function workflowOfAgent(state: WorkflowsState, agentId: string): WorkflowRun | null {
  for (const id of state.order) {
    const run = state.byId[id];
    if (run.agents.some((a) => a.agentId === agentId)) return run;
  }
  return null;
}

export function isWorkflowActive(run: WorkflowRun): boolean {
  return run.status === 'running';
}

/** 用时：在跑时从 `startedAt` 算到 `now`，停下用快照里定住的。 */
export function workflowElapsedMs(run: WorkflowRun, now: number): number {
  if (isWorkflowActive(run) && run.startedAt > 0) return Math.max(0, now - run.startedAt);
  return run.durationMs;
}

/** `skipped`：没走到（条件不成立、提前结束）；`stopped`：run 停在这一步。 */
export type WorkflowStepState = 'done' | 'current' | 'pending' | 'skipped' | 'stopped';

export interface WorkflowStep {
  /** `null`：没归到任何一步的子代理。 */
  title: string | null;
  /** 脚本写的说明：这一步做什么。 */
  detail: string;
  /** 这一步的结论（它最后一条 `log()`）。 */
  note: string | null;
  state: WorkflowStepState;
  /** 没走到、老网关不报时是 `null`。 */
  durationMs: number | null;
  agents: WorkflowAgentRow[];
}

/**
 * 一条 run 分成几步、走到哪了。声明的在前（没走到的也留着），脚本里临时冒出来的接在后面，
 * 没归到任何一步的子代理放最后一组。
 */
export function workflowSteps(run: WorkflowRun, now: number): WorkflowStep[] {
  const titles = run.phases.map((p) => p.title);
  const add = (title: string | null) => {
    if (title && !titles.includes(title)) titles.push(title);
  };
  run.phaseRuns?.forEach((p) => add(p.title));
  add(run.currentPhase);
  run.agents.forEach((a) => add(a.phase));

  const current = run.currentPhase ? titles.indexOf(run.currentPhase) : -1;
  const agentsOf = (title: string | null) => run.agents.filter((a) => a.phase === title);
  // 老网关不报走过哪几步：当前这一步和它前面的都当走过。
  const entered = titles.map(
    (title, i) => agentsOf(title).length > 0 || (run.phaseRuns ? run.phaseRuns.some((p) => p.title === title) : i <= current),
  );
  const last = entered.lastIndexOf(true);
  const running = isWorkflowActive(run);
  // 推送之后又过了多久：正在走的那一步接着走。
  const since = running && run.startedAt > 0 ? Math.max(0, now - run.startedAt - run.durationMs) : 0;

  const steps = titles.map((title, i): WorkflowStep => {
    const agents = agentsOf(title);
    const track = run.phaseRuns?.find((p) => p.title === title) ?? null;
    const live = running && (i === current || agents.some((a) => a.status === 'running'));
    let state: WorkflowStepState;
    if (live) state = 'current';
    else if (!running && run.status !== 'completed' && i === current) state = 'stopped';
    else if (entered[i]) state = 'done';
    else state = running && i > last ? 'pending' : 'skipped';
    return {
      title,
      detail: run.phases.find((p) => p.title === title)?.detail ?? '',
      note: track?.note ?? null,
      state,
      durationMs: track ? track.durationMs + (i === current ? since : 0) : null,
      agents,
    };
  });
  const loose = agentsOf(null);
  if (loose.length > 0) {
    const state = loose.some((a) => a.status === 'running') ? 'current' : 'done';
    steps.push({ title: null, detail: '', note: null, state, durationMs: null, agents: loose });
  }
  return steps;
}

// ---- 内部 ----

function put(state: WorkflowsState, run: WorkflowRun): WorkflowsState {
  const id = run.runId;
  // 比手上的旧：拉列表的结果晚于推送到达时会这样，丢掉。
  if (state.byId[id] && state.byId[id].revision > run.revision) return state;
  const order = state.byId[id] ? state.order : [...state.order, id];
  return { byId: { ...state.byId, [id]: run }, order };
}
