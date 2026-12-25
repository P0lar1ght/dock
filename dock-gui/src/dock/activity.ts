// 一段对话此刻在干什么：Spatial 的小人（1D 舞台、2D 节点）照着演，画布（MCP App）板边的小搭档也收这一份
// （hostContext 的 `dockActivity`）。怎么演在 dock-core/sketch 的 Performer，这里只认事。
// 纯函数。测试在 dock-gui/test/activity.test.ts。

import { pendingItems, visibleReasoningText, type ThreadState, type TurnItem } from "dock-core";
import type { ActivityKind } from "dock-core/sketch";
import { calledTool } from "../components/toolCall.ts";
import { drawingNow, drawingOf } from "./drawing.ts";

export interface Doing {
  kind: ActivityKind;
  /** 一小句：正在想的、正在说的、正在动的那样东西。 */
  text: string;
  /** 正在说的话有多长：在长 = 嘴在动。 */
  said: number;
  /** 从什么时候开始（毫秒时间戳）；不知道是 null。 */
  since: number | null;
  /** 哪一条（对话流里的 id）；还什么都没有是 null。 */
  at: string | null;
}

const KINDS: readonly [RegExp, ActivityKind][] = [
  [/^(todo_write|goal)/, "plan"],
  [/^(task|agent|fork|workflow|project_task)|subagent|send_message/, "delegate"],
  [/memory|remember/, "recall"],
  [/canvas|whiteboard|draw|image|picture|sketch/, "draw"],
  [/^(ask_user|handoff)/, "wait"],
  [/browser|web_|x_search|__(navigate|click|screenshot|open)|computer|cua/, "browse"],
  [/write|edit|replace|patch|apply|create/, "write"],
  [/grep|glob|search|find|list/, "search"],
  [/read|lsp|open|view|get|fetch/, "read"],
];
/** 工具名 → 在干什么；认不出的当在跑东西。 */
export const activityOfTool = (name: string): ActivityKind => KINDS.find(([re]) => re.test(name.toLowerCase()))?.[1] ?? "run";

const str = (v: unknown): string => (typeof v === "string" ? v : "");
const base = (p: string): string => p.replace(/\/+$/, "").split("/").pop() ?? p;
/** 这次调用对着什么：搜的词、读的文件、跑的命令、正画到的那一句。 */
function objectOf(name: string, args: Record<string, unknown>): string {
  const drawing = drawingOf(name, args);
  if (drawing) return drawingNow(drawing).slice(0, 80);
  const file = str(args.target_file) || str(args.file_path) || str(args.path);
  const text = str(args.command) || str(args.pattern) || str(args.query) || (file ? base(file) : "") || str(args.url) || str(args.description);
  return text.split("\n")[0].trim().slice(0, 80);
}

/** 最后一句（说话的情绪、气泡里那一小句都看它）。 */
export function lastLine(text: string): string {
  const flat = text.replace(/```[\s\S]*?(```|$)/g, " ").replace(/[`*_#>]+/g, "").replace(/\s+/g, " ").trim();
  const parts = flat.split(/(?<=[。！？!?；;]|\.\s)/).map((p) => p.trim()).filter(Boolean);
  const last = parts[parts.length - 1] ?? "";
  // 刚起头的一句还听不出什么：先看上一句。
  return [...last].length < 6 && parts.length > 1 ? parts[parts.length - 2] : last;
}

const WORDS = /[a-z']+/gi;
/** 像一句人话：够长、不是一串参数坐标。 */
function speakable(s: string, whole: boolean): boolean {
  const han = (s.match(/[\u3040-\u30ff\u3400-\u9fff\uac00-\ud7af]/g) ?? []).length;
  const words = (s.match(WORDS) ?? []).length;
  const odd = (s.match(/[[\]{}<>=|\\/_"“”:()→+\d]/g) ?? []).length;
  if (odd > s.length * 0.18) return false;
  // 还没说完的半句再长一点才拿出来。
  return han >= (whole ? 4 : 8) || (han === 0 && words >= (whole ? 4 : 6));
}
/** 正在想的那一句：最近的一句整话。只有碎片（列的坐标、参数、「Let's run」）就不出字，光看他在想。 */
export function thoughtLine(text: string): string {
  const flat = text.replace(/```[\s\S]*?(```|$)/g, "\n").replace(/[`*#]+/g, "");
  const parts = flat
    .split(/\n+|(?<=[。！？!?；;])|(?<=[a-z)]\.)\s/)
    .map((p) => p.replace(/^\s*(?:[-•>]|\d+[.)、])\s*/, "").replace(/\s+/g, " ").trim())
    .filter(Boolean);
  const done = /[。！？!?；;.\n]\s*$/.test(flat);
  for (let k = parts.length - 1; k >= Math.max(0, parts.length - 8); k--) if (speakable(parts[k], done || k < parts.length - 1)) return parts[k];
  return "";
}

/** 找到了东西：灵光一闪。别的步骤做完只是接着想。 */
const AHA = new Set<ActivityKind>(["search", "recall", "browse"]);

type Step = Extract<TurnItem, { kind: "tool" | "text" | "reasoning" }>;
const isStep = (i: TurnItem): i is Step => i.kind === "tool" || i.kind === "text" || i.kind === "reasoning";

/** `extra`：还没记进对话的（模型正在写参数的那几次调用）。 */
export function doingOf(thread: ThreadState, extra: readonly TurnItem[] = []): Doing {
  const none = { text: "", said: 0, since: null, at: null };
  const turn = thread.turns[thread.turns.length - 1];
  if (!turn) return { ...none, kind: "idle" };
  const steps = [...turn.items, ...extra].filter(isStep);
  const last = steps[steps.length - 1];
  // 并行的几个：看最上面还没完的那一个。
  const first = steps.find((i): i is Extract<Step, { kind: "tool" }> => i.kind === "tool" && i.status === "running");
  const at = last?.id ?? turn.id;
  if (turn.status !== "running") {
    if (turn.status === "failed") return { ...none, kind: "error", text: turn.error ?? "", since: turn.endedAt, at };
    return { ...none, kind: turn.status === "completed" ? "done" : "idle", since: turn.endedAt, at };
  }
  const asked = pendingItems(thread)[0];
  if (asked) return { ...none, kind: "wait", at };
  if (!last) return { ...none, kind: "listen", since: turn.startedAt, at };
  if (first) {
    const { name, args } = calledTool(first);
    return { ...none, kind: activityOfTool(name), text: objectOf(name, args), since: first.startedAt, at: first.id };
  }
  if (last.kind === "reasoning") return { ...none, kind: "think", text: thoughtLine(visibleReasoningText(last.text)), at };
  if (last.kind === "text") return { ...none, kind: "talk", text: lastLine(last.text), said: last.text.length, at };
  if (last.status === "failed") return { ...none, kind: "oops", since: last.endedAt, at };
  return { ...none, kind: AHA.has(activityOfTool(calledTool(last).name)) ? "got" : "think", since: last.endedAt, at };
}
