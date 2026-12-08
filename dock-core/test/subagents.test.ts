import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  currentActivity,
  EMPTY_SUBAGENTS,
  EMPTY_THREAD,
  parseEvent,
  parseLineage,
  parseSubagent,
  reduceSubagents,
  reduceThread,
  seedSubagents,
  subagentForToolCall,
  subagentHandle,
  taskPrompt,
  toolCallCount,
  withHistory,
  type DockEvent,
  type SubagentsState,
} from '../src/index.ts';

const agent = (status: string, extra: Record<string, unknown> = {}) => ({
  agentId: 'kid',
  toolCallId: 'call-1',
  subagentType: 'explore',
  role: '探索',
  description: '看一眼',
  status,
  startedAt: 1000,
  durationMs: 0,
  toolCalls: 0,
  output: '',
  ...extra,
});

/** 网关的推送外形：平铺 params，`seq` 为 0。 */
function updated(status: string, extra: Record<string, unknown> = {}): DockEvent {
  const e = parseEvent('subagent/updated', { seq: 0, threadId: 'th', turnId: 't1', timestamp: '1', agent: agent(status, extra) });
  assert.ok(e);
  return e;
}

/** 子代理自己的一条事件，包成 `subagent/event`（`event` 同历史条目）。 */
function child(seq: number, method: string, payload: Record<string, unknown> = {}, turnId = 't1'): DockEvent {
  const e = parseEvent('subagent/event', {
    seq: 0,
    threadId: 'th',
    turnId: 'parent-turn',
    timestamp: '1',
    agentId: 'kid',
    event: { seq, method, timestamp: String(1000 + seq), turnId, payload: { threadId: 'th', turnId, ...payload } },
  });
  assert.ok(e, method);
  return e;
}

const run = (state: SubagentsState, ...events: DockEvent[]) => events.reduce(reduceSubagents, state);

test('状态 + 对话：从头看起的子代理是完整的，工具数和当前动作从对话里算', () => {
  const s = run(
    EMPTY_SUBAGENTS,
    updated('running'),
    child(1, 'turn/started'),
    child(2, 'item/user_message', { content: '[explore] 看一眼\n\n列出 src\n\n---\n启动你的代理（agent_id 为 "main"）看不到…' }),
    child(3, 'item/tool_started', { toolCallId: 'r1', toolName: 'read_file', arguments: { target_file: 'a.ts' } }),
  );
  const kid = s.byId.kid;
  assert.equal(kid.complete, true);
  assert.equal(toolCallCount(kid), 1);
  assert.deepEqual(currentActivity(kid), { kind: 'tool', toolName: 'read_file', arguments: { target_file: 'a.ts' } });
  assert.equal(subagentForToolCall(s, 'call-1'), kid);
  const first = kid.thread.turns[0].items[0];
  assert.equal(first.kind === 'user' && taskPrompt(kid, first.text), '列出 src', '去掉 Dock 加的开头和回报说明');

  const idle = run(s, child(4, 'turn/completed', { status: 'completed' }), updated('idle', { output: '找到 3 个' }));
  assert.equal(idle.byId.kid.info.status, 'idle');
  assert.equal(currentActivity(idle.byId.kid), null, '停下了就没有当前动作');
});

test('子代理的事件不进父线程的时间线', () => {
  const parent = [updated('running'), child(1, 'turn/started')].reduce(reduceThread, EMPTY_THREAD);
  assert.equal(parent, EMPTY_THREAD);
});

test('中途接入：对话不全，攒着实时事件，拿到历史后接上', () => {
  let s = seedSubagents(EMPTY_SUBAGENTS, [agent('running', { toolCalls: 4 })]);
  s = run(s, child(7, 'item/message_delta', { delta: '还在' }));
  assert.equal(s.byId.kid.complete, false);
  assert.equal(toolCallCount(s.byId.kid), 4, '不全时不比快照少');

  s = withHistory(s, 'kid', {
    events: [
      { seq: 1, method: 'turn/started', turnId: 't1', timestamp: '1001', payload: {} },
      { seq: 2, method: 'item/user_message', turnId: 't1', timestamp: '1002', payload: { content: '任务' } },
      { seq: 6, method: 'item/message_delta', turnId: 't1', timestamp: '1006', payload: { delta: '我' } },
    ],
  });
  const kid = s.byId.kid;
  assert.equal(kid.complete, true);
  assert.equal(kid.backlog.length, 0);
  const text = kid.thread.turns[0].items.find((i) => i.kind === 'text');
  assert.equal(text?.kind === 'text' && text.text, '我还在', '历史之后接上攒着的增量');
});

test('父级中途发来的话带 origin', () => {
  const s = run(EMPTY_SUBAGENTS, updated('running'), child(1, 'turn/started'), child(2, 'item/user_message', { content: '也看 gateway', origin: 'parent' }));
  const item = s.byId.kid.thread.turns[0].items[0];
  assert.equal(item.kind === 'user' && item.origin, 'parent');
});

test('停下的子代理拿到历史后不再接攒着的旧推送（Dock 收掉它后按会话回放，序号对不上）', () => {
  let s = seedSubagents(EMPTY_SUBAGENTS, [agent('running')]);
  s = run(s, child(9, 'item/message_delta', { delta: '旧推送' }));
  s = withHistory(s, 'kid', {
    agent: agent('completed'),
    events: [
      { seq: 1, method: 'turn/started', turnId: 't1', timestamp: '1001', payload: {} },
      { seq: 2, method: 'item/message_delta', turnId: 't1', timestamp: '1002', payload: { delta: '旧推送' } },
      { seq: 3, method: 'turn/completed', turnId: 't1', timestamp: '1003', payload: { status: 'completed' } },
    ],
  });
  const text = s.byId.kid.thread.turns[0].items.find((i) => i.kind === 'text');
  assert.equal(text?.kind === 'text' && text.text, '旧推送', '不重复');
  assert.equal(s.byId.kid.info.status, 'completed');
});

test('权限请求带发起它的子代理；旧网关不带时是 null', () => {
  const ask = (params: Record<string, unknown>) =>
    reduceThread(
      EMPTY_THREAD,
      parseEvent('permission/requested', { seq: 1, threadId: 'th', turnId: 't1', timestamp: '1', requestId: 'p1', toolName: 'bash', summary: 'ls', ...params })!,
    ).turns[0].items[0];
  const fromKid = ask({ agentId: 'kid' });
  assert.equal(fromKid.kind === 'permission' && fromKid.agentId, 'kid');
  const old = ask({});
  assert.equal(old.kind === 'permission' && old.agentId, null);
});

test('盘上的子代理（不在 Dock 内存里）带 persisted，铺底后照样能按派它的调用找到', () => {
  const state = seedSubagents(EMPTY_SUBAGENTS, [
    { agentId: 'a1', toolCallId: 'call-1', subagentType: 'explore', role: '探索', description: '看一眼', status: 'completed', persisted: true },
    { agentId: 'a2', status: 'idle' },
  ]);
  assert.equal(state.byId.a1.info.persisted, true);
  assert.equal(state.byId.a2.info.persisted, false);
  assert.equal(subagentForToolCall(state, 'call-1')?.info.agentId, 'a1');
});

test('子代理的审批档位：没给或认不出的都当跟这一页走', () => {
  const state = seedSubagents(EMPTY_SUBAGENTS, [
    { agentId: 'a1', approval: 'auto' },
    { agentId: 'a2', approval: 'ask' },
    { agentId: 'a3' },
    { agentId: 'a4', approval: 'yolo' },
  ]);
  assert.deepEqual(
    ['a1', 'a2', 'a3', 'a4'].map((id) => state.byId[id].info.approval),
    ['auto', 'ask', 'inherit', 'inherit'],
  );
});

test('子代理的上下文占用跟着推送走', () => {
  const state = reduceSubagents(
    EMPTY_SUBAGENTS,
    updated('running', { context: { used: 1200, window: 128000, compactAt: 108800 } }),
  );
  const info = state.byId.kid.info;
  assert.deepEqual(info.context, { used: 1200, window: 128000, compactAt: 108800 });
});

test('网关没带 context 时就是 null（老客户端不受影响）', () => {
  const state = reduceSubagents(EMPTY_SUBAGENTS, updated('running'));
  assert.equal(state.byId.kid.info.context, null);
});

test('window 为 0 的 context 当作没有', () => {
  const state = reduceSubagents(
    EMPTY_SUBAGENTS,
    updated('running', { context: { used: 10, window: 0, compactAt: 0 } }),
  );
  assert.equal(state.byId.kid.info.context, null);
});

test('子代理的模型与推理强度跟着推送走', () => {
  const state = reduceSubagents(
    EMPTY_SUBAGENTS,
    updated('running', { model: 'test-model', effort: 'high' }),
  );
  assert.equal(state.byId.kid.info.model, 'test-model');
  assert.equal(state.byId.kid.info.effort, 'high');
});

test('没带模型时是 null', () => {
  const state = reduceSubagents(EMPTY_SUBAGENTS, updated('running'));
  assert.equal(state.byId.kid.info.model, null);
  assert.equal(state.byId.kid.info.effort, null);
});

test('对话里叫子代理：角色 id 加同角色里的序号，不认识的退回 id 前 8 位', () => {
  const s = seedSubagents(EMPTY_SUBAGENTS, [
    agent('idle', { agentId: 'a1', subagentType: 'explore' }),
    agent('running', { agentId: 'b1', subagentType: 'plan' }),
    agent('running', { agentId: 'a2', subagentType: 'explore' }),
  ]);
  assert.equal(subagentHandle(s, 'a1'), 'explore-1');
  assert.equal(subagentHandle(s, 'b1'), 'plan-1');
  assert.equal(subagentHandle(s, 'a2'), 'explore-2');
  assert.equal(subagentHandle(s, '01a2349b-92e4-7400'), '01a2349b');
});

test('子代理的来源 / 主从 / 回流：网关带了就解出来，老 Dock 没带是空', () => {
  const info = parseSubagent({
    agentId: 'a1',
    lineage: {
      parent: 'p1',
      root: 'r0',
      at: { events: 7, turn: 2 },
      context: 'empty',
      agent: 'explore',
      by: 'model',
      task: 't0',
      time: 42,
      base: 'abc123',
    },
    owner: 'p1',
    merges: [{ session: 'p1', events: 9, time: 43, kind: 'result' }, { events: 1 }],
  });
  assert.deepEqual(info?.lineage, {
    parent: 'p1',
    root: 'r0',
    at: { events: 7, turn: 2 },
    context: 'empty',
    agent: 'explore',
    by: 'model',
    task: 't0',
    time: 42,
    from: null,
    promoted: null,
    base: 'abc123',
  });
  assert.equal(info?.owner, 'p1');
  assert.equal(info?.promotedTo, null);
  assert.deepEqual(info?.merges, [{ session: 'p1', events: 9, time: 43, kind: 'result' }], '没有 session 的那条丢掉');

  const old = parseSubagent({ agentId: 'a2' });
  assert.equal(old?.lineage, null);
  assert.equal(old?.owner, null);
  assert.deepEqual(old?.merges, []);
  assert.equal(parseLineage({ at: { events: 1 } }), null, '没有 parent 不算来源');
});
