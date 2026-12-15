import assert from 'node:assert/strict';
import { test } from 'node:test';

import { EMPTY_THREAD, isRunning, parseEvent, pendingItems, reduceThread, replayHistory, type ThreadState } from '../src/index.ts';

let seq = 0;
/** 按网关实时推送的外形造一条通知：平铺 params，毫秒数字串 timestamp。 */
function note(method: string, params: Record<string, unknown> = {}, turnId = 't1', at = 1000 + seq) {
  seq += 1;
  const event = parseEvent(method, { seq, threadId: 'th', turnId, timestamp: String(at), ...params });
  assert.ok(event, method);
  return event;
}

function run(...events: ReturnType<typeof note>[]): ThreadState {
  return events.reduce(reduceThread, EMPTY_THREAD);
}

test('一轮：用户消息、文字、工具、文字，按出现顺序', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note('item/user_message', { content: '列目录' }, 't1', 1000),
    note('item/message_delta', { delta: '好的，' }),
    note('item/message_delta', { delta: '我看看' }),
    note('item/tool_started', { toolCallId: 'c1', toolName: 'list_dir', arguments: { target_directory: 'src' } }),
    note('item/tool_completed', { toolCallId: 'c1', toolName: 'list_dir', output: 'a.ts', status: 'completed' }),
    note('item/message_delta', { delta: '只有 a.ts' }),
    note('turn/completed', { status: 'completed' }, 't1', 4000),
  );
  const [turn] = s.turns;
  assert.equal(turn.status, 'completed');
  assert.equal(turn.endedAt! - turn.startedAt, 3000);
  assert.deepEqual(
    turn.items.map((i) => i.kind),
    ['user', 'text', 'tool', 'text'],
  );
  const tool = turn.items[2];
  assert.equal(tool.kind === 'tool' && tool.arguments.target_directory, 'src', '保留原始参数');
  assert.equal(turn.items[1].kind === 'text' && turn.items[1].text, '好的，我看看');
  assert.equal(isRunning(s), false);
});

test('用户消息带的图：附件带 index 与内容摘要（按它取像素）', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note('item/user_message', {
      content: '[Image #1] 这是什么',
      attachments: [
        { type: 'image', index: 0, digest: 'ab12', mimeType: 'image/png', width: 2880, height: 1800, byteLength: 4096 },
      ],
    }),
  );
  const user = s.turns[0].items[0];
  assert.equal(user.kind, 'user');
  if (user.kind !== 'user') return;
  assert.equal(user.attachments.length, 1);
  assert.equal(user.attachments[0].digest, 'ab12');
  assert.equal(user.attachments[0].index, 0);
  assert.equal(user.attachments[0].width, 2880);
});

test('seq 不大于已处理的事件是重复，跳过（订阅与拉历史重叠）', () => {
  seq = 0;
  const a = note('turn/started');
  const b = note('item/message_delta', { delta: 'x' });
  const s = run(a, b, b, a);
  assert.equal(s.turns.length, 1);
  assert.equal(s.turns[0].items.length, 1);
});

test('失败与停止：状态、错误原文；跑到一半的工具随一轮结束记为 cancelled', () => {
  seq = 0;
  const failed = run(note('turn/started'), note('turn/completed', { status: 'failed', error: 'HTTP 500' }));
  assert.equal(failed.turns[0].status, 'failed');
  assert.equal(failed.turns[0].error, 'HTTP 500');

  const stopped = run(
    note('turn/started', {}, 't2'),
    note('item/tool_started', { toolCallId: 'c', toolName: 'bash', arguments: {} }, 't2'),
    note('permission/requested', { requestId: 'p1', toolName: 'bash', summary: 'sleep' }, 't2'),
    note('turn/completed', { status: 'cancelled' }, 't2'),
  );
  const items = stopped.turns[0].items;
  assert.equal(items[0].kind === 'tool' && items[0].status, 'cancelled');
  assert.equal(items[1].kind === 'permission' && items[1].decision, 'cancelled');
  assert.deepEqual(pendingItems(stopped), [], '一轮结束后没有还在等的交互');
});

test('交互：权限、提问、计划在等用户时进 pendingItems，resolved 后移出', () => {
  seq = 0;
  let s = run(
    note('turn/started'),
    note('permission/requested', { requestId: 'p1', toolName: 'bash', summary: 'ls' }),
    note('interaction/requested', {
      interactionId: 'q1',
      questions: [{ id: 'q', header: 'h', question: '选哪个？', options: [{ label: 'A', description: 'a', recommended: false }] }],
    }),
  );
  assert.deepEqual(
    pendingItems(s).map((i) => i.kind),
    ['permission', 'question'],
  );
  s = reduceThread(s, note('permission/resolved', { requestId: 'p1', decision: 'approve', always: false }));
  s = reduceThread(s, note('interaction/resolved', { interactionId: 'q1' }));
  assert.deepEqual(pendingItems(s), []);
  assert.equal(s.turns[0].status, 'running', '轮还开着');
  assert.equal(isRunning(s), false, '这一轮只有交互、没有任务在跑：不算运行中');
});

test('pendingItems：别的事（流式增量、旧轮次）不换在等的那条的引用，处理后马上移出', () => {
  seq = 0;
  let s = run(
    note('turn/started', {}, 't1'),
    note('permission/requested', { requestId: 'p0', toolName: 'bash', summary: 'ls' }, 't1'),
    note('turn/completed', { status: 'completed' }, 't1'),
    note('turn/started', {}, 't2'),
    note('permission/requested', { requestId: 'p1', toolName: 'bash', summary: 'ls' }, 't2'),
  );
  const first = pendingItems(s)[0];
  assert.equal(first.id, 'p1', '结束了的轮次里没答的已作废，不再算在等');
  // GUI 按引用比较（useThreadSelector）：增量把在跑的那一轮换成新对象，在等的条目还是同一个。
  s = reduceThread(s, note('item/message_delta', { delta: '等你批准' }, 't2'));
  assert.equal(pendingItems(s)[0], first);
  s = reduceThread(s, note('permission/resolved', { requestId: 'p1', decision: 'deny', always: false }, 't2'));
  assert.deepEqual(pendingItems(s), []);
});

test('提问：多选题带 multiSelect，旧网关没这个字段时算单选', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('interaction/requested', {
      interactionId: 'q1',
      questions: [
        { id: 'a', question: '多选？', options: [], multiSelect: true },
        { id: 'b', question: '单选？', options: [] },
      ],
    }),
  );
  const item = pendingItems(s)[0];
  assert.deepEqual(
    item.kind === 'question' && item.questions.map((q) => q.multiSelect),
    [true, false],
  );
});

test('浏览器接手的提问带 browserHandoff，普通提问和旧网关没有这个字段时是 false', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('interaction/requested', {
      interactionId: 'q1',
      browserHandoff: true,
      questions: [{ id: 'browser_handoff', question: '接手？', options: [] }],
    }),
    note('interaction/requested', { interactionId: 'q2', questions: [{ id: 'a', question: '选？', options: [] }] }),
  );
  assert.deepEqual(
    pendingItems(s).map((i) => i.kind === 'question' && i.browserHandoff),
    [true, false],
  );
});

test('工具失败照网关的 status，不按输出猜', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('item/tool_started', { toolCallId: 'c', toolName: 'bash', arguments: { command: 'false' } }),
    note('item/tool_completed', { toolCallId: 'c', toolName: 'bash', output: 'Error 看着像错但成功了', status: 'completed' }),
  );
  const tool = s.turns[0].items[0];
  assert.equal(tool.kind === 'tool' && tool.status, 'completed');
});

test('权限门拒绝的工具是 denied，和普通失败分开', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('item/tool_started', { toolCallId: 'c', toolName: 'bash', arguments: { command: 'rm -rf x' } }),
    note('item/tool_completed', { toolCallId: 'c', toolName: 'bash', output: '权限被拒绝', status: 'denied' }),
  );
  const tool = s.turns[0].items[0];
  assert.equal(tool.kind === 'tool' && tool.status, 'denied');
});

test('智能授权替用户做的决定挂到那次工具调用上', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('item/tool_started', { toolCallId: 'a', toolName: 'bash', arguments: { command: 'npm test' } }),
    note('item/tool_approval', { toolCallId: 'a', by: 'judge', reason: '跑项目的测试' }),
    note('item/tool_completed', { toolCallId: 'a', toolName: 'bash', output: 'ok', status: 'completed' }),
    note('item/tool_started', { toolCallId: 'b', toolName: 'bash', arguments: { command: 'git push' } }),
    note('item/tool_approval', { toolCallId: 'b', by: 'timeout', reason: '等了 15 分钟没人批准，这次没执行' }),
    note('item/tool_completed', { toolCallId: 'b', toolName: 'bash', output: '权限被拒绝：没人批准', status: 'denied' }),
    note('item/tool_started', { toolCallId: 'c', toolName: 'bash', arguments: { command: 'ls' } }),
  );
  const [a, b, c] = s.turns[0].items;
  assert.deepEqual(a.kind === 'tool' && a.approval, { by: 'judge', reason: '跑项目的测试' });
  assert.equal(a.kind === 'tool' && a.status, 'completed', '跑完不丢说明');
  assert.deepEqual(b.kind === 'tool' && b.approval, { by: 'timeout', reason: '等了 15 分钟没人批准，这次没执行' });
  assert.equal(c.kind === 'tool' && c.approval, undefined);
});

test('没见过 turn/started 的事件（订阅晚了）补一轮，不丢', () => {
  seq = 0;
  const s = run(note('item/message_delta', { delta: '中途加入' }, 't9'));
  assert.equal(s.turns[0].id, 't9');
  assert.equal(s.turns[0].items[0].kind, 'text');
});

test('replayHistory 吃 thread/history 的 events 外形（payload 包一层、seq 在外面）', () => {
  const s = replayHistory([
    { method: 'turn/started', seq: 1, timestamp: '100000', payload: { turnId: 't1', status: 'running' } },
    { method: 'item/user_message', seq: 2, timestamp: '100000', payload: { turnId: 't1', content: 'hi' } },
    { method: 'turn/completed', seq: 3, timestamp: '130000', payload: { turnId: 't1', status: 'completed' } },
  ]);
  assert.equal(s.seq, 3);
  assert.equal(s.turns[0].endedAt! - s.turns[0].startedAt, 30000);
  assert.equal(s.turns[0].items[0].kind === 'user' && s.turns[0].items[0].text, 'hi');
});

test('没变的轮次保持同一个引用（UI 按引用比较）', () => {
  seq = 0;
  const s1 = run(note('turn/started', {}, 't1'), note('turn/completed', {}, 't1'), note('turn/started', {}, 't2'));
  const s2 = reduceThread(s1, note('item/message_delta', { delta: 'x' }, 't2'));
  assert.equal(s2.turns[0], s1.turns[0]);
  assert.notEqual(s2.turns[1], s1.turns[1]);
});

test('认不出的方法返回 null（协议只做加法）', () => {
  assert.equal(parseEvent('future/thing', {}), null);
});

test('思考：连续增量并成一条，来了正文就算想完（endedAt 取正文的时间）', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note('item/reasoning_delta', { delta: '先看' }, 't1', 1100),
    note('item/reasoning_delta', { delta: '文件' }, 't1', 1500),
    note('item/message_delta', { delta: '好' }, 't1', 4100),
    note('item/reasoning_delta', { delta: '再想' }, 't1', 5000),
    note('turn/completed', { status: 'completed' }, 't1', 6000),
  );
  const items = s.turns[0].items;
  assert.deepEqual(
    items.map((i) => [i.kind, 'text' in i ? i.text : '']),
    [
      ['reasoning', '先看文件'],
      ['text', '好'],
      ['reasoning', '再想'],
    ],
  );
  const [first, , second] = items;
  assert.ok(first.kind === 'reasoning' && first.startedAt === 1100 && first.endedAt === 4100);
  // 一轮结束时还开着的思考也收口。
  assert.ok(second.kind === 'reasoning' && second.endedAt === 6000);
});

test('工具结果里的图：带网关给的 index，旧网关不带就是空数组', () => {
  seq = 0;
  const s = run(
    note('turn/started'),
    note('item/tool_started', { toolCallId: 'shot', toolName: 'mcp_cua-driver__get_window_state', arguments: {} }),
    note('item/tool_completed', {
      toolCallId: 'shot',
      toolName: 'mcp_cua-driver__get_window_state',
      output: 'tree',
      status: 'completed',
      attachments: [{ type: 'image', index: 1, mimeType: 'image/png', width: 1440, height: 900, byteLength: 2048 }],
    }),
    note('item/tool_started', { toolCallId: 'old', toolName: 'bash', arguments: {} }),
    note('item/tool_completed', { toolCallId: 'old', toolName: 'bash', output: '', status: 'completed' }),
  );
  const [shot, old] = s.turns[0].items;
  assert.deepEqual(shot.kind === 'tool' && shot.images.map((i) => [i.index, i.width, i.height]), [[1, 1440, 900]]);
  assert.deepEqual(old.kind === 'tool' && old.images, []);
});

/** 压缩进展只推不记：`seq` 为 0，不受去重影响。 */
function progress(params: Record<string, unknown>) {
  const event = parseEvent('context/compacted', { seq: 0, threadId: 'th', turnId: 't1', timestamp: '0', ...params });
  assert.ok(event);
  return event;
}

test('压缩：进展是线程级状态，完成标记落在轮里，完成推送把前后占用补到标记上', () => {
  seq = 0;
  let s = run(note('turn/started', {}, 't1'), note('item/user_message', { content: '读完整个仓库' }));
  s = reduceThread(
    s,
    progress({ status: 'running', trigger: 'auto', phase: 'summary', attempt: 2, maxAttempts: 3, retryReason: '摘要过短', outputTokens: 120, beforeTokens: 180000, elapsedMs: 4200 }),
  );
  assert.equal(s.compaction?.status, 'running');
  assert.equal(s.compaction?.attempt, 2);
  assert.equal(s.compaction?.retryReason, '摘要过短');
  assert.equal(s.compaction?.afterTokens, null);
  const sameSeq = s.seq;

  s = reduceThread(s, note('item/compaction', { itemId: 'compaction-9', status: 'completed' }));
  s = reduceThread(s, progress({ status: 'completed', trigger: 'auto', phase: 'apply', beforeTokens: 180000, afterTokens: 21000, elapsedMs: 9000 }));
  assert.equal(s.compaction?.status, 'completed');
  const item = s.turns[0].items.at(-1);
  assert.deepEqual(item?.kind === 'compaction' && [item.trigger, item.beforeTokens, item.afterTokens, item.elapsedMs], ['auto', 180000, 21000, 9000]);
  // 紧接着又压一次、没有新标记：同一个标记换成最新的数。
  s = reduceThread(s, progress({ status: 'completed', trigger: 'manual', phase: 'apply', beforeTokens: 21000, afterTokens: 15000, elapsedMs: 4000 }));
  const again = s.turns[0].items.at(-1);
  assert.deepEqual(again?.kind === 'compaction' && [again.trigger, again.beforeTokens, again.afterTokens], ['manual', 21000, 15000]);
  s = reduceThread(s, note('turn/started', {}, 't2'));
  assert.equal(s.compaction?.status, 'completed', '压成了的留着');
  assert.ok(s.seq > sameSeq, '标记占序号，进展不占');

  const replayed = replayHistory([
    { method: 'turn/started', seq: 1, timestamp: '1', payload: { turnId: 't1' } },
    { method: 'item/compaction', seq: 2, timestamp: '2', payload: { turnId: 't1', itemId: 'compaction-2' } },
  ]);
  const old = replayed.turns[0].items[0];
  assert.deepEqual(old.kind === 'compaction' && [old.trigger, old.beforeTokens, old.afterTokens], [null, null, null], '回放历史没有数字');
  assert.equal(replayed.compaction, null);
});

test('压缩失败与停止：带原因，标记不动', () => {
  seq = 0;
  let s = run(note('turn/started', {}, 't1'));
  s = reduceThread(s, progress({ status: 'failed', phase: 'summary', attempt: 3, maxAttempts: 3, error: '压缩失败：摘要过短。' }));
  assert.equal(s.compaction?.status, 'failed');
  assert.equal(s.compaction?.error, '压缩失败：摘要过短。');
  s = reduceThread(s, progress({ status: 'cancelled' }));
  assert.equal(s.compaction?.status, 'cancelled');
  s = reduceThread(s, note('turn/started', {}, 't2'));
  assert.equal(s.compaction, null, '下一轮开始，没压成的那次就交代完了');
  assert.equal(parseEvent('context/compacted', { status: 'weird' }), null);
});

test('插话：前一段带 steered 收尾，插话那条用户消息带 steered，新一段接着跑', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1'),
    note('item/user_message', { content: '先做 A' }, 't1'),
    note('item/message_delta', { delta: '在做 A' }, 't1'),
    note('turn/completed', { status: 'completed', steered: true }, 't1'),
    note('turn/started', {}, 't2'),
    note('item/user_message', { content: '改做 B', steered: true }, 't2'),
  );
  const [first, second] = s.turns;
  assert.equal(first.steered, true);
  assert.equal(first.status, 'completed');
  const user = second.items[0];
  assert.equal(user.kind === 'user' && user.steered, true);
  assert.equal(isRunning(s), true, '插话之后这一轮还在跑');
  const plain = run(note('turn/started', {}, 't3'), note('turn/completed', { status: 'completed' }, 't3'));
  assert.equal(plain.turns[0].steered, undefined, '普通结束不带 steered');
});

test('侧边聊天笔记：挂在它落下的那一轮上（已结束的轮不会被重新打开），重复推送不重复', () => {
  seq = 0;
  const before = [
    note('turn/started', {}, 't1'),
    note('item/user_message', { content: '先做 A' }, 't1'),
    note('turn/completed', { status: 'completed' }, 't1'),
  ];
  const merged = note('item/side_note', { itemId: 'side-note-4', text: 'retry 要退避' }, 't1');
  const s = run(...before, merged);
  const [turn] = s.turns;
  assert.equal(s.turns.length, 1, '不另开一轮');
  assert.equal(turn.status, 'completed', '笔记不让这一轮重新跑起来');
  const card = turn.items[1];
  assert.equal(card.kind === 'sideNote' && card.text, 'retry 要退避');
  assert.equal(isRunning(s), false);
  const again = reduceThread(s, { ...merged, seq: merged.seq + 1 });
  assert.equal(again.turns[0].items.length, 2, '同一张笔记不重复');
});

test('只有交互在等用户的那一轮不算「运行中」（网关给 MCP elicitation 单开一轮时）', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note(
      'elicit/requested',
      { elicitId: 'e1', server: 'sungods', message: 'Choose a PolarBytes generator', heading: 'Generator (1/1)' },
      't1',
      1001,
    ),
  );
  assert.equal(s.turns[0].status, 'running', '网关给交互单开了一轮');
  assert.equal(isRunning(s), false, '光有交互在等用户：agent 没有在跑，不该显示成运行中');
  assert.equal(pendingItems(s).length, 1, '交互照旧在等用户回答');
  assert.equal(pendingItems(s)[0].kind, 'elicit');
});

test('交互处理完了、这一轮没有别的动静：还是不算在跑', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note('permission/requested', { requestId: 'p1', toolName: 'mcp_sungods__x', summary: '装 JAR' }, 't1', 1001),
    note('permission/resolved', { requestId: 'p1', decision: 'approve', always: false }, 't1', 1002),
  );
  assert.equal(isRunning(s), false, '只有一条已处理的权限请求：没有任务在跑');
  assert.equal(pendingItems(s).length, 0);
});

test('这一轮有用户消息 / 正文 / 工具：照旧算在跑', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1', 1000),
    note('item/user_message', { content: '打开 MCP App' }, 't1', 1000),
  );
  assert.equal(isRunning(s), true, '用户刚发出去，这一轮在跑');
});

test('子代理发给主会话的话与回合结束：item/agent_message 落成一条，信箱续跑的那一轮由它开轮', () => {
  seq = 0;
  const started = note('turn/started', {}, 't2');
  const message = note('item/agent_message', { itemId: 'agent-message-2', from: 'kid', kind: 'message', text: '仓库只有 README' }, 't2');
  const done = note(
    'item/agent_message',
    { itemId: 'agent-message-3', from: 'kid', kind: 'turn_end', text: '', interrupted: true, durationMs: 1200 },
    't2',
  );
  const s = run(started, message, done, note('item/message_delta', { delta: '收到' }, 't2'));
  const [turn] = s.turns;
  const [first, second] = turn.items;
  assert.deepEqual(first.kind === 'agentMessage' && [first.from, first.type, first.text], ['kid', 'message', '仓库只有 README']);
  assert.deepEqual(
    second.kind === 'agentMessage' && [second.type, second.interrupted, second.durationMs],
    ['turn_end', true, 1200],
  );
  assert.equal(turn.items[2].kind, 'text');
  const again = reduceThread(s, { ...message, seq: s.seq + 1 });
  assert.equal(again.turns[0].items.length, 3, '同一条不重复');
  assert.equal(parseEvent('item/agent_message', { seq: 9, threadId: 'th', turnId: 't2', text: 'x' }), null, '没有 from 不认');
  assert.equal(first.kind === 'agentMessage' && first.to, null, '发给主会话的没有 to');
});

test('同组组员之间直接发的话：带 to，主会话闲着时挂在最近那一轮上，不另开一轮', () => {
  seq = 0;
  const s = run(
    note('turn/started', {}, 't1'),
    note('item/message_delta', { delta: '派好了' }, 't1'),
    note('turn/completed', { status: 'completed' }, 't1'),
    note('item/agent_message', { itemId: 'agent-message-4', from: 'kid-a', to: 'kid-b', kind: 'message', text: '你那边查到了吗' }, 't1'),
  );
  assert.equal(s.turns.length, 1);
  assert.equal(isRunning(s), false, '组员互发不让主会话变成在跑');
  const last = s.turns[0].items.at(-1)!;
  assert.deepEqual(
    last.kind === 'agentMessage' && [last.from, last.to, last.type, last.text],
    ['kid-a', 'kid-b', 'message', '你那边查到了吗'],
  );
});

test('注入块：item/system_reminder 落成 systemReminder，没有 itemId 时按序号起', () => {
  seq = 0;
  const s = run(
    note('item/system_reminder', { text: '规约', chars: 2, placement: 'preamble' }, 't1'),
    note('turn/started', {}, 't1'),
    note('item/user_message', { content: '你好' }, 't1'),
    note('item/system_reminder', { text: '很长…', chars: 30000, truncated: true }, 't1'),
  );
  const reminders = s.turns[0].items.filter((i) => i.kind === 'systemReminder');
  assert.equal(reminders.length, 2);
  const [rules, long] = reminders;
  assert.deepEqual(rules.kind === 'systemReminder' && [rules.id, rules.placement], ['system-reminder-1', 'preamble']);
  assert.deepEqual(long.kind === 'systemReminder' && [long.truncated, long.chars, long.placement], [true, 30000, 'tail']);
});

test('turn/status updates retryStatus transiently and clears on streaming output or turn/completed', () => {
  seq = 0;
  let s = run(
    note('turn/started', {}, 't1', 1000),
    note('item/user_message', { content: 'hi' }, 't1', 1001),
  );
  const retry = parseEvent('turn/status', {
    seq: 0,
    threadId: 'th',
    turnId: 't1',
    status: '限流，2s 后重试 (1/2) [grok-4]',
  });
  assert.ok(retry);
  s = reduceThread(s, retry);
  assert.equal(s.retryStatus, '限流，2s 后重试 (1/2) [grok-4]');

  s = reduceThread(s, note('item/message_delta', { delta: 'ok' }, 't1', 1002));
  assert.equal(s.retryStatus, null);

  const fallback = parseEvent('turn/status', {
    seq: 0,
    threadId: 'th',
    turnId: 't1',
    status: '已切换备用模型 claude-sonnet-4-5，正在重试…',
  });
  assert.ok(fallback);
  s = reduceThread(s, fallback);
  assert.equal(s.retryStatus, '已切换备用模型 claude-sonnet-4-5，正在重试…');

  const cleared = parseEvent('turn/status', { seq: 0, threadId: 'th', turnId: 't1', status: null });
  assert.ok(cleared);
  s = reduceThread(s, cleared);
  assert.equal(s.retryStatus, null);

  s = reduceThread(s, fallback);
  assert.equal(s.retryStatus, '已切换备用模型 claude-sonnet-4-5，正在重试…');

  s = reduceThread(s, note('turn/completed', { status: 'completed' }, 't1', 1003));
  assert.equal(s.retryStatus, null);
});
