import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  EMPTY_THREAD,
  EMPTY_WORKFLOWS,
  parseEvent,
  reduceThread,
  reduceWorkflows,
  seedWorkflows,
  workflowElapsedMs,
  workflowForToolCall,
  workflowOfAgent,
  workflowSteps,
  type DockEvent,
} from '../src/index.ts';

const run = (status: string, extra: Record<string, unknown> = {}) => ({
  runId: 'wf_1',
  toolCallId: 'call-wf',
  name: 'deep-research',
  description: '调研',
  builtin: true,
  status,
  phases: [
    { title: 'Plan', detail: '拆问题' },
    { title: 'Research', detail: '并行查' },
  ],
  currentPhase: 'Plan',
  startedAt: 1000,
  durationMs: 0,
  agentBudget: 128,
  agentsUsed: 1,
  agents: [{ agentId: 'kid-1', label: 'research-planner', phase: 'Plan', status: 'running', durationMs: 0, tokensUsed: 0, latestReport: null }],
  logs: ['planning'],
  ...extra,
});

/** 网关的推送外形：平铺 params，`seq` 为 0。 */
function updated(status: string, extra: Record<string, unknown> = {}): DockEvent {
  const e = parseEvent('workflow/updated', { seq: 0, threadId: 'th', turnId: 't1', timestamp: '1', run: run(status, extra) });
  assert.ok(e);
  return e;
}

test('workflow/updated 解析成 run，坏的丢掉', () => {
  const e = updated('running');
  assert.equal(e.method, 'workflow/updated');
  if (e.method !== 'workflow/updated') return;
  assert.equal(e.run.runId, 'wf_1');
  assert.equal(e.run.agents[0].phase, 'Plan');
  assert.equal(e.run.result, null);
  assert.equal(parseEvent('workflow/updated', { seq: 0, threadId: 'th', turnId: 't1', timestamp: '1', run: {} }), null);
});

test('推送按 run id 换新，先起的在前；铺底不打乱顺序', () => {
  let state = seedWorkflows(EMPTY_WORKFLOWS, [run('running'), run('completed', { runId: 'wf_2', toolCallId: 'call-2' })]);
  assert.deepEqual(state.order, ['wf_1', 'wf_2']);
  state = reduceWorkflows(state, updated('completed', { result: '# 报告', durationMs: 5000 }));
  assert.deepEqual(state.order, ['wf_1', 'wf_2']);
  assert.equal(state.byId.wf_1.status, 'completed');
  assert.equal(state.byId.wf_1.result, '# 报告');
  assert.equal(workflowForToolCall(state, 'call-2')?.runId, 'wf_2');
  assert.equal(workflowOfAgent(state, 'kid-1')?.runId, 'wf_1');
  assert.equal(workflowOfAgent(state, 'nobody'), null);
});

test('旧快照不盖新的：拉列表的结果晚于推送到达', () => {
  let state = reduceWorkflows(EMPTY_WORKFLOWS, updated('completed', { revision: 9 }));
  state = seedWorkflows(state, [run('running', { revision: 3 })]);
  assert.equal(state.byId.wf_1.status, 'completed');
  state = reduceWorkflows(state, updated('completed', { revision: 10, result: 'x' }));
  assert.equal(state.byId.wf_1.result, 'x');
});

test('用时：在跑算到现在，结束用定住的', () => {
  const e = updated('running');
  if (e.method !== 'workflow/updated') return;
  assert.equal(workflowElapsedMs(e.run, 4000), 3000);
  const done = updated('completed', { durationMs: 7000 });
  if (done.method !== 'workflow/updated') return;
  assert.equal(workflowElapsedMs(done.run, 99999), 7000);
});

const parsed = (status: string, extra: Record<string, unknown> = {}) => {
  const e = updated(status, extra);
  assert.equal(e.method, 'workflow/updated');
  if (e.method !== 'workflow/updated') throw new Error('不会到这');
  return e.run;
};
const agent = (agentId: string, phase: string | null, status: string) => ({ agentId, label: agentId, phase, status });

test('分步：走过的、正在走的、还没到的；结论取这一步最后一条日志', () => {
  const r = parsed('running', {
    phases: [{ title: '拆', detail: '拆问题' }, { title: '查' }, { title: '写' }],
    currentPhase: '查',
    startedAt: 1000,
    durationMs: 5000,
    phaseRuns: [
      { title: '拆', note: '拆成 2 个', durationMs: 2000 },
      { title: '查', note: null, durationMs: 3000 },
    ],
    agents: [agent('a', '拆', 'completed'), agent('b', '查', 'running'), agent('c', null, 'completed')],
  });
  // 推送是 6000 时的样子，又过了 1 秒：只有正在走的那一步接着走。
  const steps = workflowSteps(r, 7000);
  assert.deepEqual(
    steps.map((s) => [s.title, s.state, s.durationMs, s.agents.map((a) => a.agentId)]),
    [
      ['拆', 'done', 2000, ['a']],
      ['查', 'current', 4000, ['b']],
      ['写', 'pending', null, []],
      [null, 'done', null, ['c']],
    ],
  );
  assert.equal(steps[0].note, '拆成 2 个');
  assert.equal(steps[0].detail, '拆问题');
});

test('分步：跳过的、提前结束没走到的、停在半路的', () => {
  const phases = [{ title: '审查' }, { title: '核实' }, { title: '报告' }];
  const states = (status: string, currentPhase: string, entered: string[]) =>
    workflowSteps(parsed(status, { phases, currentPhase, agents: [], phaseRuns: entered.map((title) => ({ title, durationMs: 1 })) }), 0).map((s) => s.state);
  // 快速模式不核实：已经走到报告，中间那步算跳过，不是「还没到」。
  assert.deepEqual(states('running', '报告', ['审查', '报告']), ['done', 'skipped', 'current']);
  assert.deepEqual(states('completed', '审查', ['审查']), ['done', 'skipped', 'skipped']);
  assert.deepEqual(states('failed', '核实', ['审查', '核实']), ['done', 'stopped', 'skipped']);
});

test('分步：没声明的阶段接在后面；老网关不报走过哪几步也能分', () => {
  const loop = parsed('running', { phases: [], currentPhase: '修', phaseRuns: [{ title: '查', durationMs: 1 }, { title: '修', durationMs: 1 }], agents: [] });
  assert.deepEqual(workflowSteps(loop, 0).map((s) => [s.title, s.state]), [['查', 'done'], ['修', 'current']]);

  const old = parsed('running', { currentPhase: 'Research' });
  assert.equal(old.phaseRuns, null);
  assert.equal(old.agents[0].title, null);
  assert.deepEqual(workflowSteps(old, 0).map((s) => [s.title, s.state, s.durationMs]), [['Plan', 'current', null], ['Research', 'current', null]]);
});

test('结果里认得的几样单独解析，没有就是 null', () => {
  assert.equal(parsed('completed', { result: 'x' }).resultView, null);
  const r = parsed('completed', { title: '代码审查', resultView: { status: 'clean', path: '/x/review.md', summary: null, report: '# 好' } });
  assert.equal(r.title, '代码审查');
  assert.deepEqual(r.resultView, { status: 'clean', path: '/x/review.md', summary: null, report: '# 好' });
});

test('workflow/updated 不进线程自己的时间线', () => {
  const e = updated('running');
  assert.equal(reduceThread(EMPTY_THREAD, e), EMPTY_THREAD);
});
