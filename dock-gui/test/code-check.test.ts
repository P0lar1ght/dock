// 「改完代码多出来的错误」那条提醒：拆成总数和一条条错误；别的提醒不认。
import assert from "node:assert/strict";
import { test } from "node:test";
import { parseCodeCheck } from "../src/dock/codeCheck.ts";

const reminder = (body: string) => `<system-reminder>\n${body}\n</system-reminder>`;

test("刚改的文件：列出来的比总数少", () => {
  const text = reminder(
    "# 代码检查\n刚才的改动之后多出 7 个错误：\nsrc/a b.ts:12 Type 'string' is not assignable to type 'number'.\nsrc/c.ts:3 Cannot find name 'x: 1'.\n另有 5 个没列。\n还没改完就接着改，改错了就修。",
  );
  assert.deepEqual(parseCodeCheck(text), {
    total: 7,
    closing: false,
    problems: [
      { path: "src/a b.ts", line: 12, message: "Type 'string' is not assignable to type 'number'." },
      { path: "src/c.ts", line: 3, message: "Cannot find name 'x: 1'." },
    ],
  });
});

test("收尾前那次", () => {
  const text = reminder("# 代码检查\n收尾前又看了一遍，多出 1 个错误，多半是这次改动牵连的：\nb.rs:4 expected 2 arguments, found 1\n该修的修掉；不用管的，在回复里说一句为什么。");
  assert.equal(parseCodeCheck(text)?.closing, true);
});

test("别的提醒、改过写法的都按普通提醒画", () => {
  assert.equal(parseCodeCheck(reminder("# 长期记忆\n多出 1 个错误：\na.ts:1 x")), null);
  assert.equal(parseCodeCheck(reminder("# 代码检查\n出错了")), null);
  assert.equal(parseCodeCheck(""), null);
});
