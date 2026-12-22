import { test } from 'node:test';
import assert from 'node:assert/strict';
import { changesOfAgent, changesOfCall, EMPTY_TURN_CHANGES, parseEvent, reduceTurnChanges, reduceThread, seedTurnChanges, turnChangesOf, EMPTY_THREAD } from '../src/index.ts';

const pushed = (changes: Record<string, unknown>) =>
  parseEvent('turn/changes/updated', { seq: 0, threadId: 'th', turnId: changes.turnId, changes })!;

test('每轮改动：铺底、推送覆盖、全改回原样的不算有改动', () => {
  const seeded = seedTurnChanges([
    { turnId: 't1', files: [{ path: 'a.ts', absPath: '/p/a.ts', status: 'modified', added: 2, removed: 1 }], added: 2, removed: 1 },
    { files: [] },
  ]);
  assert.deepEqual(Object.keys(seeded.byTurn), ['t1']);
  const file = turnChangesOf(seeded, 't1')!.files[0];
  assert.deepEqual(file, { path: 'a.ts', absPath: '/p/a.ts', status: 'modified', added: 2, removed: 1, skipped: null, renamedFrom: null, unsure: false, calls: [] });

  const event = pushed({ turnId: 't2', files: [{ path: 'big.bin', status: 'weird', skipped: '文件太大' }], reverted: true });
  const next = reduceTurnChanges(seeded, event);
  const t2 = turnChangesOf(next, 't2')!;
  assert.equal(t2.reverted, true);
  assert.equal(t2.files[0].status, 'modified', '认不出的状态当改过');
  assert.equal(t2.files[0].skipped, '文件太大');

  const emptied = reduceTurnChanges(next, pushed({ turnId: 't1', files: [] }));
  assert.equal(turnChangesOf(emptied, 't1'), null);
  assert.equal(reduceTurnChanges(EMPTY_TURN_CHANGES, parseEvent('turn/started', { seq: 1, turnId: 't1' })!), EMPTY_TURN_CHANGES);
  assert.equal(reduceThread(EMPTY_THREAD, event), EMPTY_THREAD, '线程状态不管它');
});

test('一次调用改了什么：行数只算它自己那几笔；子代理的不混进主对话同名的调用', () => {
  const state = seedTurnChanges([
    {
      turnId: 't1',
      files: [
        {
          path: 'a.ts',
          added: 5,
          removed: 2,
          calls: [
            { itemId: 'c1', toolName: 'search_replace', via: 'edit', added: 4, removed: 1 },
            { itemId: 'c2', toolName: 'bash', via: 'command', added: 1, removed: 1 },
          ],
        },
        { path: 'lib/b.ts', renamedFrom: 'src/b.ts', unsure: true, calls: [{ itemId: 'c2', toolName: 'bash', via: 'command', added: 3, removed: 0 }] },
        { path: 'c.ts', calls: [{ itemId: 'c2', toolName: 'bash', via: '以后的新来路', agentId: 'kid', added: 7, removed: 0 }] },
      ],
      git: [{ itemId: 'c3', op: 'checkout', files: 12 }],
      omitted: 3,
    },
  ]);
  const bash = changesOfCall(state, 'c2')!;
  assert.deepEqual(bash.files.map((f) => [f.file.path, f.added, f.removed]), [['a.ts', 1, 1], ['lib/b.ts', 3, 0]]);
  assert.deepEqual([bash.added, bash.removed], [4, 1]);
  assert.equal(bash.files[1].file.renamedFrom, 'src/b.ts');
  assert.deepEqual(bash.files.map((f) => f.file.unsure), [false, true]);
  assert.deepEqual(changesOfAgent(state, 'kid')!.files.map((f) => f.file.path), ['c.ts']);
  assert.deepEqual(changesOfCall(state, 'c3'), { files: [], added: 0, removed: 0, git: [{ itemId: 'c3', op: 'checkout', files: 12, dir: null }] });
  assert.equal(changesOfCall(state, 'c9'), null);
  const only = reduceTurnChanges(state, pushed({ turnId: 't2', files: [], git: [{ itemId: 'c4', op: 'clone', files: 3, dir: 'vendor/x' }] }));
  assert.equal(turnChangesOf(only, 't2')!.git[0].dir, 'vendor/x', '只换了一批的也有卡');
  assert.equal(turnChangesOf(state, 't1')!.omitted, 3);
});
