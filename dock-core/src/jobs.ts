// 一个线程的后台任务（`job/updated` / `job/list`）：后台 bash、转入后台的命令、`monitor`，
// 含它派的子代理起的（`agentId`）。纯函数、不可变更新。
//
// 任务只活在 Dock 的内存里：Dock 重启后 `job/list` 是空的。输出不随推送来，要看就取
// `job/output`（落盘文件的结尾）。

import type { DockEvent, JobInfo } from './events.ts';
import { parseJob } from './events.ts';

export interface JobsState {
  byId: Record<string, JobInfo>;
  /** 先起的在前。 */
  order: string[];
}

export const EMPTY_JOBS: JobsState = { byId: {}, order: [] };

/** `job/list` 的结果铺底。 */
export function seedJobs(state: JobsState, jobs: readonly Record<string, unknown>[]): JobsState {
  let next = state;
  for (const raw of jobs) {
    const job = parseJob(raw);
    if (job) next = put(next, job);
  }
  return next;
}

/** 实时推送。不是任务的事件原样返回。 */
export function reduceJobs(state: JobsState, event: DockEvent): JobsState {
  return event.method === 'job/updated' ? put(state, event.job) : state;
}

// ---- 查询 ----

export function isJobActive(job: JobInfo): boolean {
  return job.status === 'running';
}

/** 用时：在跑时从 `startedAt` 算到 `now`，结束了算到 `endedAt`。 */
export function jobElapsedMs(job: JobInfo, now: number): number {
  const end = job.endedAt ?? now;
  return job.startedAt > 0 ? Math.max(0, end - job.startedAt) : 0;
}

/** 列表里叫它的名字：调用时写的说明，没有就是命令本身的第一行。 */
export function jobTitle(job: JobInfo): string {
  return job.description || job.command.split('\n')[0];
}

function put(state: JobsState, job: JobInfo): JobsState {
  const before = state.byId[job.jobId];
  // 推送可能晚于 `job/list` 到：已经结束的不被一条更旧的「在跑」盖回去。
  if (before && before.status !== 'running' && job.status === 'running') return state;
  const order = before ? state.order : [...state.order, job.jobId];
  return { byId: { ...state.byId, [job.jobId]: job }, order };
}
