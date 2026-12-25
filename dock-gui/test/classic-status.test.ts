// 经典界面的状态标记：等的是哪次工具调用、「最近」不重复展开着的项目。
import assert from "node:assert/strict";
import { test } from "node:test";
import type { TurnItem } from "dock-core";
import { recentOutside } from "../src/dock/lineage.ts";
import { waitingTool } from "../src/dock/waiting.ts";
import type { SessionSummary } from "../src/model.ts";

const tool = (id: string, name: string, status = "running") => ({ kind: "tool", id, name, status }) as unknown as TurnItem;
const ask = (toolName: string, decision: string | null = null, agentId: string | null = null) =>
  ({ kind: "permission", id: "p", toolName, decision, agentId }) as unknown as TurnItem;

test("等批准的那条标出来，批准以后就不标", () => {
  assert.deepEqual(waitingTool([tool("a", "read_file", "completed"), tool("b", "bash"), ask("bash")]), { id: "b", label: "等你批准" });
  assert.equal(waitingTool([tool("b", "bash"), ask("bash", "approve")]), null);
});

test("提问也算在等你", () => {
  const q = { kind: "question", id: "q", questions: [], resolved: false } as unknown as TurnItem;
  assert.deepEqual(waitingTool([tool("a", "ask_user_question"), q]), { id: "a", label: "等你回答" });
});

test("同名的跑着几条、或者是子代理要的：认不准就不标", () => {
  assert.equal(waitingTool([tool("a", "bash"), tool("b", "bash"), ask("bash")]), null);
  assert.equal(waitingTool([tool("a", "bash"), ask("bash", null, "agent-1")]), null);
});

test("「最近」：展开的项目里列着的不重复，收在「显示更多」里的照样列", () => {
  const all = ["a", "b", "c"].map((id) => ({ id }) as SessionSummary);
  const ids = (listed: string[]) => recentOutside(all, new Set(listed)).map((s) => s.id);
  assert.deepEqual(ids(["a", "b"]), ["c"]);
  assert.deepEqual(ids(["a", "b", "c"]), []);
  assert.equal(recentOutside(all, new Set()), all);
});
