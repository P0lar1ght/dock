import assert from 'node:assert/strict';
import { test } from 'node:test';

import { EMPTY_THREAD, feedToolOutput, parseEvent, reduceThread, type ToolOutputDelta, type ToolOutputStream } from '../src/index.ts';

function delta(chunk: number, text: string, skipped = 0): ToolOutputDelta {
  const e = parseEvent('item/tool_output_delta', { threadId: 't', turnId: 'u', toolCallId: 'c1', toolName: 'bash', chunk, delta: text, skipped, seq: 0 });
  assert.ok(e && e.method === 'item/tool_output_delta');
  return e;
}

test('parseEvent: item/tool_output_delta 的字段；不进时间线', () => {
  const e = delta(2, 'ok 1\n', 40);
  assert.equal(e.toolCallId, 'c1');
  assert.equal(e.chunk, 2);
  assert.equal(e.delta, 'ok 1\n');
  assert.equal(e.skipped, 40);
  assert.equal(reduceThread(EMPTY_THREAD, e), EMPTY_THREAD);
});

test('feedToolOutput: 依次接起来，重复的旧段忽略', () => {
  let s: ToolOutputStream | undefined;
  s = feedToolOutput(s, delta(0, 'a\n'));
  s = feedToolOutput(s, delta(1, 'b\n'));
  assert.equal(s.text, 'a\nb\n');
  assert.equal(s.gap, false);
  assert.equal(feedToolOutput(s, delta(1, 'b\n')), s);
});

test('feedToolOutput: 漏了段 / 被丢掉一截 / 中途接入：只留断点之后的，标上 gap', () => {
  const s = feedToolOutput(undefined, delta(0, 'a\n'));
  const lost = feedToolOutput(s, delta(2, 'c\n'));
  assert.deepEqual([lost.text, lost.gap, lost.next], ['c\n', true, 3]);
  const skipped = feedToolOutput(s, delta(1, 'z\n', 9000));
  assert.deepEqual([skipped.text, skipped.gap], ['z\n', true]);
  const late = feedToolOutput(undefined, delta(5, 'e\n'));
  assert.deepEqual([late.text, late.gap, late.next], ['e\n', true, 6]);
  assert.equal(feedToolOutput(late, delta(6, 'f\n')).text, 'e\nf\n', '断过之后照常往下接');
});

test('feedToolOutput: 超过上限只留结尾，从一行开头起', () => {
  let s: ToolOutputStream | undefined;
  for (let i = 0; i < 10; i++) s = feedToolOutput(s, delta(i, `line ${i}\n`), 20);
  assert.equal(s!.text, 'line 8\nline 9\n');
  assert.equal(s!.gap, true);
});
