// 1D 舞台：一次工具调用读成「一个动作」（谁、对着什么、在干嘛、结果一句话）。纯函数，不碰 DOM。
// 测试在 dock-gui/test/one-d.test.ts。

import type { CallChanges, PendingItem, TurnItem } from "dock-core";
import { searchLimits, searchResult } from "../../../components/tools/webSearch.ts";
import { drawingOf } from "../../../dock/drawing.ts";

export type ToolItem = Extract<TurnItem, { kind: "tool" }>;

/** 动作的种类：决定小人的姿势、卡片怎么演。 */
export type ActKind = "search" | "read" | "edit" | "write" | "shell" | "todo" | "agent" | "web" | "other";

const str = (v: unknown): string => (typeof v === "string" ? v : "");

/** 按需工具经 `use_tool` 调：拆出真正调的那颗。 */
export function called(item: Pick<ToolItem, "name" | "arguments">): { name: string; args: Record<string, unknown> } {
  if (item.name !== "use_tool") return { name: item.name, args: item.arguments };
  const input = item.arguments.tool_input;
  return {
    name: str(item.arguments.tool_name) || "use_tool",
    args: input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : {},
  };
}

export function kindOf(name: string): ActKind {
  switch (name) {
    case "grep":
    case "glob":
    case "memory_search":
      return "search";
    case "read_file":
    case "memory_get":
    case "lsp":
      return "read";
    case "search_replace":
    case "edit_file":
      return "edit";
    case "write_file":
      return "write";
    case "bash":
    case "run_terminal_cmd":
    case "monitor":
      return "shell";
    case "todo_write":
      return "todo";
    case "task":
      return "agent";
    case "web_fetch":
    case "web_search":
    case "x_search":
      return "web";
    default:
      return /browser|__(navigate|click|screenshot)/.test(name) ? "web" : "other";
  }
}

export const filePath = (args: Record<string, unknown>): string => str(args.target_file) || str(args.file_path) || str(args.path);
export const baseName = (path: string): string => path.replace(/\/+$/, "").split("/").pop() ?? path;
export const newText = (args: Record<string, unknown>): string => str(args.new_string) || str(args.contents) || str(args.content);

// ---- 搜索 ----

export interface Hit {
  file: string;
  line: number;
  text: string;
}

/** `路径:行:正文` 的命中行（上下文行 `路径-行-正文` 不算）。 */
export function grepHits(output: string): Hit[] {
  const out: Hit[] = [];
  for (const row of output.split("\n")) {
    const m = row.match(/^(.+?):(\d+):(.*)$/);
    if (m) out.push({ file: m[1], line: Number(m[2]), text: m[3] });
  }
  return out;
}

/** 只列文件的搜索（`files_with_matches` / `count`）：每行一个路径。 */
function grepFiles(output: string): string[] {
  return output
    .split("\n")
    .map((r) => r.replace(/:\d+$/, "").trim())
    .filter((r) => r !== "" && !/\s/.test(r) && /[/.]/.test(r));
}

export function pattern(args: Record<string, unknown>): string {
  return str(args.pattern) || str(args.query) || str(args.glob_pattern);
}

/** 搜索词当正则用；写错了的正则当没有。 */
export function patternRe(source: string): RegExp | null {
  if (!source) return null;
  try {
    return new RegExp(source, "i");
  } catch {
    return null;
  }
}

// ---- 读文件 ----

export interface CodeRow {
  n: number;
  text: string;
}

/** `read_file` 的输出：只有第 1 行和每逢 10 的行带 `N→`，其余顺着数；末尾的截断说明不要。 */
export function readRows(output: string, start: number): CodeRow[] {
  const cut = output.lastIndexOf("\n\n[… truncated");
  const body = (cut < 0 ? output : output.slice(0, cut)).replace(/\n+$/, "");
  if (!body) return [];
  let n = start - 1;
  return body.split("\n").map((row) => {
    const m = row.match(/^(\d+)→(.*)$/);
    n = m ? Number(m[1]) : n + 1;
    return { n, text: m ? m[2] : row };
  });
}

/** 露出来的那一段：有和刚才搜的有关的行就从它前面一点开始，没有就从头。`hot` 是有关的行号。 */
export function readWindow(rows: CodeRow[], re: RegExp | null, size: number): { rows: CodeRow[]; hot: Set<number> } {
  const at = re ? rows.findIndex((r) => re.test(r.text)) : -1;
  const from = at < 0 ? 0 : Math.max(0, Math.min(at - 2, rows.length - size));
  const shown = rows.slice(from, from + size);
  return { rows: shown, hot: new Set(re ? shown.filter((r) => re.test(r.text)).map((r) => r.n) : []) };
}

// ---- 跑命令 ----

// eslint-disable-next-line no-control-regex
const ANSI = /\u001b\[[0-9;?]*[ -/]*[@-~]/g;
/** 终端输出 → 一行行的字：去掉颜色码，`\r` 重画的行只留最后那次。 */
export function termLines(output: string): string[] {
  return output
    .replace(ANSI, "")
    .replace(/\r\n/g, "\n")
    .split("\n")
    .map((l) => l.slice(l.lastIndexOf("\r") + 1).trimEnd());
}

export interface TestRun {
  /** 按出现顺序：过了没有、叫什么。 */
  cases: { ok: boolean; name: string }[];
  /** 收尾那行写的数；还没跑到收尾就按已经出现的数。 */
  pass: number;
  fail: number;
  /** 看到收尾那行了。 */
  done: boolean;
}

const CASE: [RegExp, boolean][] = [
  [/^\s*(?:✔|✓|√)\s+(.+?)(?:\s+\([\d.]+\s*m?s\))?$/, true],
  [/^\s*(?:✖|✗|×|✕)\s+(.+?)(?:\s+\([\d.]+\s*m?s\))?$/, false],
  [/^\s*ok \d+ - (.+)$/, true],
  [/^\s*not ok \d+ - (.+)$/, false],
  [/^test (.+?) \.\.\. ok$/, true],
  [/^test (.+?) \.\.\. FAILED$/, false],
  [/^\s*PASS \[[^\]]*\]\s+(.+)$/, true],
  [/^\s*FAIL \[[^\]]*\]\s+(.+)$/, false],
  [/^(\S+::\S+) PASSED\b/, true],
  [/^(\S+::\S+) FAILED\b/, false],
];

/**
 * 从命令输出里认测试：node --test / vitest / jest / mocha、cargo test、nextest、pytest。
 * 认不出一条用例、也没有收尾那行就是 `null`（不是测试，按普通终端画）。
 */
export function parseTests(output: string): TestRun | null {
  const lines = termLines(output);
  const cases: TestRun["cases"] = [];
  const seen = new Set<string>();
  let pass = -1;
  let fail = -1;
  // 失败的用例收尾时会再列一遍（node、nextest、cargo 都是）：按名字去重。
  let listing = false;
  for (const line of lines) {
    if (/^\s*✖ failing tests:/.test(line) || /^failures:$/.test(line)) listing = true;
    let m: RegExpMatchArray | null;
    if ((m = line.match(/^(?:ℹ|#) pass (\d+)$/))) pass = Number(m[1]);
    else if ((m = line.match(/^(?:ℹ|#) fail (\d+)$/))) fail = Number(m[1]);
    else if ((m = line.match(/^test result: \w+\. (\d+) passed; (\d+) failed/))) {
      // cargo 每个测试程序各写一行：加起来。
      pass = Math.max(0, pass) + Number(m[1]);
      fail = Math.max(0, fail) + Number(m[2]);
      listing = false;
    } else if ((m = line.match(/tests? run: (\d+) passed(?:.*?, (\d+) failed)?/))) {
      pass = Number(m[1]);
      fail = Number(m[2] ?? 0);
    } else if ((m = line.match(/^\s*Tests:?\s+(?:(\d+) failed[,|\s]+)?(?:\d+ skipped[,|\s]+)?(\d+) passed/))) {
      pass = Number(m[2]);
      fail = Number(m[1] ?? 0);
    } else if ((m = line.match(/^=+ (?:(\d+) failed, )?(\d+) passed.* in [\d.]+s/))) {
      pass = Number(m[2]);
      fail = Number(m[1] ?? 0);
    } else if (!listing) {
      for (const [re, ok] of CASE) {
        const hit = line.match(re);
        if (!hit) continue;
        const name = hit[1].trim();
        if (!seen.has(name)) cases.push({ ok, name });
        seen.add(name);
        break;
      }
    }
  }
  const done = pass >= 0 || fail >= 0;
  if (!done && cases.length === 0) return null;
  const count = (ok: boolean) => cases.filter((c) => c.ok === ok).length;
  return { cases, pass: pass >= 0 ? pass : count(true), fail: fail >= 0 ? fail : count(false), done };
}

/** 工具结果里命令自己的输出：去掉 `exit N` 头和 Dock 加在尾巴上的方括号说明。 */
export function shellOutput(output: string): string[] {
  const lines = termLines(output);
  while (lines.length && lines[lines.length - 1] === "") lines.pop();
  if (/^exit (?:exit status: )?\d+$/.test(lines[0] ?? "")) lines.shift();
  return lines;
}

// ---- 一句话 ----

/** 这个动作对着谁：文件名、搜索词、命令的说明……`mono` = 路径 / 命令，用等宽字。 */
export function targetOf(item: ToolItem): { text: string; mono: boolean; title: string } {
  const { name, args } = called(item);
  switch (kindOf(name)) {
    case "search":
      return { text: pattern(args), mono: true, title: [pattern(args), str(args.path)].filter(Boolean).join("  在 ") };
    case "read":
    case "edit":
    case "write": {
      const path = filePath(args);
      return { text: baseName(path), mono: true, title: path };
    }
    case "shell": {
      const command = str(args.command).replace(/\s+/g, " ").trim();
      const said = str(args.description).replace(/\s+/g, " ").trim();
      // 说明就是那个动词（「跑测试」）：写命令，别说两遍。
      const same = said !== "" && said === verbOf(item);
      return same ? { text: command, mono: true, title: command } : { text: said || command, mono: !said, title: command };
    }
    case "agent": {
      const said = str(args.description) || str(args.prompt);
      return { text: said.replace(/\s+/g, " ").trim(), mono: false, title: str(args.prompt) };
    }
    case "web": {
      const url = str(args.url);
      const query = str(args.query);
      if (query) return { text: [query, ...searchLimits(args)].join(" · "), mono: false, title: query };
      return { text: url.replace(/^https?:\/\/(www\.)?/, "").replace(/\/$/, ""), mono: true, title: url };
    }
    default: {
      const drawing = drawingOf(name, args);
      if (drawing) return { text: drawing.about, mono: false, title: drawing.about };
      if (name === "handoff_to_user") return { text: str(args.reason), mono: false, title: str(args.reason) };
      if (name === "ask_user_question") {
        const said = (Array.isArray(args.questions) ? args.questions : []).map((q) => str((q as { question?: unknown })?.question)).filter(Boolean).join(" / ");
        return { text: said, mono: false, title: said };
      }
      return { text: "", mono: false, title: "" };
    }
  }
}

const VERB: Record<Exclude<ActKind, "other">, string> = {
  search: "搜",
  read: "读",
  edit: "改",
  write: "写",
  shell: "跑",
  todo: "列要做的事",
  agent: "派子代理",
  web: "上网看",
};
/** 手写的那个动词；认不出的工具没有（用工具自己的叫法）。 */
export function verbOf(item: ToolItem): string | null {
  const { name, args } = called(item);
  if (name === "lsp") return null;
  if (name === "ask_user_question") return "问你";
  if (name === "handoff_to_user") return "请你接手";
  const drawing = drawingOf(name, args);
  if (drawing) return drawing.verb;
  const kind = kindOf(name);
  if (kind === "other") return null;
  if (name === "x_search") return "搜 X";
  if (kind === "web" && name !== "web_fetch" && name !== "web_search") return null;
  if (kind === "web" && name === "web_search") return "搜网页";
  if (kind === "shell" && name === "monitor") return "盯着";
  if (kind === "shell" && looksLikeTest(str(args.command))) return "跑测试";
  return VERB[kind];
}

export const looksLikeTest = (command: string): boolean =>
  /\b(?:npm|pnpm|yarn|bun|cargo|go|make|deno|swift)\s+(?:run\s+)?(?:nextest|test\S*)\b|\b(?:pytest|vitest|jest|mocha|playwright test|node --test)\b/.test(command);

const plural = (n: number, unit: string) => `${n} ${unit}`;

/** 画完了说画了多少，不念工具写给模型的回话。 */
function drawnLine(name: string, args: Record<string, unknown>): string {
  const drawing = drawingOf(name, args);
  if (!drawing) return "";
  const scenes = drawing.steps.filter((s) => s.scene).length;
  if (drawing.steps.length) return `讲了 ${drawing.steps.length} 步${scenes > 1 ? ` · ${scenes} 场` : ""}`;
  return drawing.things.length ? drawing.things.slice(0, 4).join("、") + (drawing.things.length > 4 ? "…" : "") : "";
}

/** 结果一句话（卡片收起时那一行）。空串 = 没什么可说的。 */
export function resultLine(item: ToolItem, changed: CallChanges | null = null): string {
  const { name, args } = called(item);
  const out = item.output.trim();
  if (item.status === "running") return "";
  if (item.status === "denied") return "没让它做";
  if (item.status === "cancelled") return "停下了";
  if (item.status === "failed" && kindOf(name) !== "shell") return out.split("\n")[0]?.replace(/^Error:\s*/, "") || "没成";
  switch (kindOf(name)) {
    case "search": {
      const hits = grepHits(out);
      const files = new Map<string, number>();
      for (const h of hits) files.set(h.file, (files.get(h.file) ?? 0) + 1);
      if (files.size === 1) return plural(hits.length, "处");
      if (files.size > 1) {
        const top = [...files].slice(0, 2).map(([f, n]) => `${baseName(f)} ${n} 处`);
        return top.join(" · ") + (files.size > 2 ? ` · 另 ${files.size - 2} 个文件` : "");
      }
      const list = grepFiles(out);
      return list.length ? plural(list.length, "个文件") : /no matches|no files/i.test(out) ? "没搜到" : (out.split("\n")[0] ?? "");
    }
    case "read": {
      if (name === "lsp" || name === "memory_get") return out.split("\n")[0] ?? "";
      if (/\nImage content included inline\s*$/.test(item.output)) return "一张图";
      const rows = readRows(item.output, Number(args.offset) || 1);
      if (!rows.length) return "空文件";
      const from = rows[0].n;
      const to = rows[rows.length - 1].n;
      return from === 1 ? `${to} 行` : `第 ${from}–${to} 行`;
    }
    case "edit": {
      const { add, del } = changed ? { add: changed.added, del: changed.removed } : lineCount(str(args.old_string), str(args.new_string));
      return `+${add} −${del}`;
    }
    case "write":
      // 覆盖已有文件的：真正变了的几行，不是整个文件的行数。
      if (changed && changed.removed > 0) return `+${changed.added} −${changed.removed}`;
      return `+${newText(args).replace(/\n$/, "").split("\n").length} 行`;
    case "shell": {
      if (out.startsWith("[Command moved to background]")) return "转到后台接着跑";
      const tests = parseTests(out);
      if (tests?.done) return tests.fail ? `${tests.pass} 个过 · ${tests.fail} 个挂` : `${tests.pass} 个全过`;
      if (changed?.files.length && item.status !== "failed") return `动了 ${changed.files.length} 个文件`;
      const lines = shellOutput(item.output).filter((l) => l.trim());
      return lines[lines.length - 1]?.trim() || (item.status === "failed" ? "没成" : "没有输出");
    }
    case "todo":
      return "";
    case "web":
      if (name === "web_search" || name === "x_search") return searchResult(item.output);
      return out.split("\n").find((l) => l.trim())?.trim() ?? "";
    default:
      // 问你的、请你接手的：原文是写给模型的整句，这里只露你怎么答的。
      if (name === "ask_user_question") return [...out.matchAll(/"[^"]+"="([^"]*)"/g)].map((m) => m[1]).join(" / ") || "没回答";
      if (name === "handoff_to_user") return out.startsWith("用户说已经") ? "做完了" : "没做完";
      return drawnLine(name, args) || (out.split("\n").find((l) => l.trim())?.trim() ?? "");
  }
}

/** 卡片右上角的短结果：命中好几个文件时只报总数，细的在卡里。 */
export function shortResult(item: ToolItem, changed: CallChanges | null = null): string {
  if (item.status === "completed" && kindOf(called(item).name) === "search") {
    const hits = grepHits(item.output).length;
    if (hits) return plural(hits, "处");
  }
  return resultLine(item, changed);
}

/** 多了几行、少了几行（按行的多重集算，够数数用；细到位置的 diff 见 specs.tsx）。 */
export function lineCount(oldText: string, text: string): { add: number; del: number } {
  const left = new Map<string, number>();
  const a = oldText ? oldText.split("\n") : [];
  const b = text ? text.split("\n") : [];
  for (const l of a) left.set(l, (left.get(l) ?? 0) + 1);
  let same = 0;
  for (const l of b) {
    const n = left.get(l) ?? 0;
    if (n > 0) {
      left.set(l, n - 1);
      same++;
    }
  }
  return { add: b.length - same, del: a.length - same };
}

// ---- 等批准：这条请求说的是哪次调用 ----

/**
 * 权限请求不带调用 id：按工具名 + 摘要对到正在跑的那一条（摘要由 Dock 的 permission_summary 拼：
 * 命令工具首行 `$ 完整命令`，其余 `工具名 参数`）。对不上、或者好几条分不清，就回 `null`（留给底下那张卡）。
 */
export function itemForPermission(items: readonly TurnItem[], pending: PendingItem): string | null {
  if (pending.kind !== "permission" || pending.agentId) return null;
  const running = items.filter((i): i is ToolItem => i.kind === "tool" && i.status === "running");
  const named = running.filter((i) => i.name === pending.toolName || called(i).name === pending.toolName);
  if (named.length <= 1) return named[0]?.id ?? null;
  const head = pending.summary.split("\n")[0];
  const said = named.filter((i) => {
    const args = called(i).args;
    const command = str(args.command).trim().replace(/\n/g, " ");
    if (command) return head === `$ ${command}`;
    const path = filePath(args);
    return path !== "" && head.includes(path);
  });
  // 一模一样的两条：先问的是排在前面那条。
  return said[0]?.id ?? null;
}

/** 等你点头时他问的那句。 */
export function askLine(items: readonly TurnItem[], pending: PendingItem): string {
  if (pending.kind !== "permission") return "想问你一句";
  const claimed = itemForPermission(items, pending);
  const tool = items.find((i): i is ToolItem => i.kind === "tool" && i.id === claimed);
  const kind = tool ? kindOf(called(tool).name) : "other";
  return kind === "shell" ? "能跑吗？" : kind === "edit" || kind === "write" ? "能改吗？" : "可以吗？";
}

/** 一组路径各取认得出的最短写法：平时只写文件名，重名的往前带上目录。 */
export function shortNames(paths: readonly string[]): string[] {
  const parts = paths.map((p) => p.split("/").filter(Boolean));
  return parts.map((mine, i) => {
    for (let n = 1; n < mine.length; n++) {
      const name = mine.slice(-n).join("/");
      if (parts.every((other, j) => j === i || paths[j] === paths[i] || other.slice(-n).join("/") !== name)) return name;
    }
    return mine.join("/") || paths[i];
  });
}
