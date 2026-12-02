import assert from 'node:assert/strict';
import { test } from 'node:test';

import { EMPTY_JOBS, EMPTY_THREAD, jobElapsedMs, jobTitle, parseEvent, reduceJobs, reduceThread, seedJobs } from '../src/index.ts';

const job = (status: string, extra: Record<string, unknown> = {}) => ({
  jobId: 'job-1',
  command: 'cargo test\n--all',
  description: null,
  kind: 'bash',
  status,
  exitCode: null,
  startedAt: 1000,
  endedAt: null,
  lastLine: 'Compiling dock',
  agentId: null,
  ...extra,
});

function updated(status: string, extra: Record<string, unknown> = {}) {
  const e = parseEvent('job/updated', { seq: 0, threadId: 'th', turnId: 't1', timestamp: '1', job: job(status, extra) });
  assert.ok(e);
  return e;
}

test('job/list 铺底、job/updated 改状态：先起的在前，同一条不重复', () => {
  let s = seedJobs(EMPTY_JOBS, [job('running'), job('running', { jobId: 'job-2', kind: 'monitor', description: '看日志' })]);
  assert.deepEqual(s.order, ['job-1', 'job-2']);
  s = reduceJobs(s, updated('failed', { exitCode: 1, endedAt: 4000 }));
  assert.deepEqual(s.order, ['job-1', 'job-2']);
  const first = s.byId['job-1'];
  assert.deepEqual([first.status, first.exitCode, jobElapsedMs(first, 9999)], ['failed', 1, 3000]);
  assert.equal(jobTitle(first), 'cargo test', '没写说明就用命令第一行');
  assert.equal(jobTitle(s.byId['job-2']), '看日志');
  assert.equal(jobElapsedMs(s.byId['job-2'], 2500), 1500, '在跑的算到现在');
});

test('结束了的不被晚到的「在跑」盖回去；job/updated 不进线程自己的时间线', () => {
  const s = reduceJobs(seedJobs(EMPTY_JOBS, [job('killed', { endedAt: 2000 })]), updated('running'));
  assert.equal(s.byId['job-1'].status, 'killed');
  assert.equal(reduceThread(EMPTY_THREAD, updated('running')), EMPTY_THREAD);
});
