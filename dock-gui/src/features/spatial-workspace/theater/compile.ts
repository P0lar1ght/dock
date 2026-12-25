// 动画：一轮对话 → 分镜表。每个镜头只说「在干什么、对着什么、看到了什么」，怎么画在 scene.ts、放多久在 reel.ts。
// 只按字面认，不猜意思：哪几行要紧 = 接下来那段思考 / 正文里原样提到的。
// 纯函数。测试在 dock-gui/test/theater.test.ts。

import { visibleReasoningText, type CallChanges, type Turn, type TurnItem } from "dock-core";
import { parseWebSearch, plainSnippet, postAuthor } from "../../../components/tools/webSearch.ts";
import { thoughtLine } from "../../../dock/activity.ts";
import { drawingOf } from "../../../dock/drawing.ts";
import { todoItems } from "../../../dock/todos.ts";
import { baseName, called, filePath, kindOf, newText, parseTests, readRows, shellOutput, type ToolItem } from "../one-d/acts.ts";
import { parseCommand, type Segment } from "./command.ts";

/** 一个动作是哪一类（决定台上摆什么、小人怎么动）。 */
export type Cls = "look" | "edit" | "run" | "branch" | "commit" | "send" | "web" | "desk" | "plan" | "memory" | "ask" | "kid" | "back" | "wait" | "draw" | "tool";

export interface Row {
  /** 行号 / `文件:行号`；清单里是状态（`x` 做完、`>` 在做）。 */
  no: string;
  text: string;
  /** 要紧的那几行。 */
  hot: boolean;
}
export interface Clue {
  file: string;
  text: string;
}
export interface Act {
  cls: Cls;
  title: string;
  /** 它自己写的一句说明（命令的 `description`）。 */
  cap: string;
  rows: Row[];
  ok: boolean;
  /** 改文件：划掉的、新写的、剩下的。 */
  old: string[];
  fresh: string[];
  rest: string[];
  add: number;
  del: number;
  created: boolean;
  /** 模型还在写参数：写到现在的最后几行。 */
  live: string[];
  tests: { pass: number; fail: number } | null;
  files: string[];
  /** 派出去的是哪次调用 / 回来的是哪个子代理：按它认人。 */
  who: string;
  /** 派出去就不等了（后台跑）。 */
  away: boolean;
  /** 搜东西（放大镜），不是读一个文件（教鞭）。 */
  scan: boolean;
  image: { itemId: string; index: number; width: number; height: number } | null;
  /** 提交完顺手推上去了。 */
  pushed: boolean;
}

export type BeatKind = "note" | "think" | "say" | "tell" | "idle" | "end" | "act";
export interface Beat {
  /** 同一件事一直是同一个 key：边跑边放时靠它对上。 */
  key: string;
  kind: BeatKind;
  /** 还没完（在想、在说、在跑、在写参数）。 */
  open: boolean;
  /** 真实里从哪到哪（这一轮开始后的毫秒）。 */
  r0: number;
  r1: number;
  text: string;
  /** 想的时候放出来的一两句。 */
  think: string[];
  act: Act | null;
  /** 对话流里的哪一条。 */
  itemId: string;
  ok: boolean;
}

// ---- 字 ----

// eslint-disable-next-line no-control-regex
const ANSI = /\u001b\[[0-9;?]*[A-Za-z]/g;
const ROWS = 14;
/** 一次结果最多看这么多字：几百 KB 的输出不从头扫到尾。 */
const SCAN_CHARS = 120_000;

/** 去掉颜色码和项目目录的绝对路径。 */
function clean(s: string, cwd: string): string {
  const t = s.replace(ANSI, "").replace(/\t/g, "  ").replace(/\r/g, "");
  return cwd ? t.split(`${cwd.replace(/\/$/, "")}/`).join("") : t;
}
/** Markdown → 能念的字。 */
export function plain(s: string): string {
  return s
    .replace(/```[\s\S]*?(```|$)/g, "")
    .replace(/\*\*|__|`/g, "")
    .replace(/!?\[([^\]]*)\]\([^)]*\)/g, "$1")
    .replace(/^\s*([-*#>]+|\d+\.)\s+/gm, "")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}
const cut = (s: string, n: number): string => (s.length > n ? `${s.slice(0, n - 1)}…` : s);
const count = (s: string, re: RegExp): number => s.match(re)?.length ?? 0;

/** 说的话里拿来放进气泡的头一段。 */
export function firstLine(text: string, max = 74): string {
  const line = plain(text).split("\n").map((l) => l.trim()).find((l) => l && !/^[|\-\s:]+$/.test(l)) ?? "";
  if (line.length <= max) return line;
  const at = line.slice(0, max).search(/[。；，,][^。；，,]*$/);
  return `${line.slice(0, at > 20 ? at : max - 1)}…`;
}

const CODEY = /^(import|export|const|let|function|return)\b|[{};]\s*$|^[|{}<>()=\-\s]+/;
/** 一段思考里挑一两句最要紧的：下结论的、起疑的、打算怎么做的。 */
export function pickThoughts(text: string, seconds: number): string[] {
  const all = plain(text)
    .split(/(?<=[。！？!?；])|\n+|(?<=[a-z)]\.)\s/)
    .map((s) => s.trim())
    .filter((s) => s.length >= 8 && s.length <= 60 && !CODEY.test(s) && !/[:：]$/.test(s) && !/^用户/.test(s) && count(s, /[（(「]/g) === count(s, /[）)」]/g));
  const worth = (s: string): number =>
    (/关键|所以|原来|其实|根因|说明|结论|就是|没有|不是|because|so |actually/i.test(s) ? 3 : 0) +
    (/先|让我|现在|需要|要不要|确认|验证|let me|need/i.test(s) ? 1.5 : 0) +
    (/[?？]/.test(s) ? 2 : 0) +
    (s.length <= 34 ? 1 : 0) -
    count(s, /[`{}<>=_/]/g) * 0.3;
  const best = all
    .map((s, i) => ({ i, k: worth(s) }))
    .sort((a, b) => b.k - a.k)
    .slice(0, seconds > 9 ? 2 : 1)
    .map((x) => x.i)
    .sort((a, b) => a - b)
    .map((i) => all[i]);
  if (best.length) return best;
  const last = thoughtLine(text);
  return last ? [cut(last, 60)] : [];
}

// ---- 看到了什么 ----

/** 网址露出人能读的那一截。 */
function readableUrls(line: string): string {
  return line.replace(/https?(%3A|:)\S+/gi, (raw) => {
    let url = raw;
    try {
      url = decodeURIComponent(raw);
    } catch {
      /* 写坏了的百分号编码：原样 */
    }
    return url.replace(/&rut=.*$/, "").replace(/^https?:\/\/(www\.)?/, "");
  });
}
/** 接下来提到的词：反引号里的、够长的标识符。 */
function wordsOf(next: string): string[] {
  const quoted = (next.match(/`([^`\n]{3,60})`/g) ?? []).map((w) => w.slice(1, -1));
  return [...new Set([...quoted, ...(next.match(/[A-Za-z_][\w.]{5,}/g) ?? [])])].slice(0, 80);
}
/** 行首的「文件:行号」不算内容。 */
const bodyOf = (line: string): string => line.replace(/^[\w@./-]+\.\w+[:-]\d+[:-]/, "").replace(/^\s*\d+[→:-]/, "");

/** 结果里露出来的一段，和其中要紧的两行。 */
function rowsOf(lines: { no: string; text: string }[], next: string): Row[] {
  if (!lines.length) return [];
  const words = wordsOf(next);
  const score = lines.map(({ text }) => {
    if (count(text, /[\w\u4e00-\u9fff]/g) < 10) return 0;
    return words.reduce((n, w) => (text.includes(w) ? n + (w.length > 10 ? 2 : 1) : n), 0);
  });
  const top = score.reduce((a, b) => Math.max(a, b), 0);
  const best = top > 0 ? score.indexOf(top) : 0;
  const from = Math.max(0, Math.min(best - 5, lines.length - ROWS));
  const shown = lines.slice(from, from + ROWS);
  const hot = new Set(
    shown
      .map((_, i) => ({ i, k: score[from + i] }))
      .filter((x) => x.k > 0)
      .sort((a, b) => b.k - a.k)
      .slice(0, 2)
      .map((x) => x.i),
  );
  return shown.map((l, i) => ({ no: l.no, text: l.text.replace(/^\s{8,}/, "    "), hot: hot.has(i) }));
}
/** 光有括号引号的行、一整坨 JSON：给程序看的，不上台。 */
const NOISE = /^[\s{}[\]()"',:;`*|.-]*$|^\s*[{[]["{].{120,}/;
/** 搜网页 → 标题和摘要各一行；搜 X → 谁说了什么。 */
function hitLines(name: string, output: string): { no: string; text: string }[] {
  return parseWebSearch(output.split("\n")).hits.flatMap((hit, i) => {
    if (name === "x_search") return [{ no: `@${postAuthor(hit).handle}`, text: cut(hit.snippet, 140) }];
    const lines = [{ no: `${i + 1}`, text: hit.title || hit.url.hostname }];
    return hit.snippet ? [...lines, { no: "", text: cut(plainSnippet(hit.snippet), 140) }] : lines;
  });
}
/** 命令、搜索的输出 → 一行行（认出行号和文件名）。 */
function linesOf(output: string, cwd: string): { no: string; text: string }[] {
  if (/^\s*(no [\w ]{0,20}(matches|results|files)|未找到|没有匹配)/i.test(output)) return [];
  return readableUrls(clean(output.slice(0, SCAN_CHARS), cwd))
    .split("\n")
    .filter((l) => l.trim() && !/^(Search results for|HTTP \d+ |ok$|Exit code|exit )/.test(l) && !/^\s*[=\-#]{3,}/.test(l) && !NOISE.test(l))
    .map((l) => {
      const hit = l.match(/^([\w@./-]+\.\w+)[:-](\d+)[:-](.*)$/);
      if (hit) return { no: `${baseName(hit[1])}:${hit[2]}`, text: hit[3] };
      const numbered = l.match(/^\s*(\d+)(?:→|[:-])(.*)$/);
      return numbered ? { no: numbered[1], text: numbered[2] } : { no: "", text: bodyOf(l) };
    });
}

/** 剪下来贴到线索墙上的那几行。 */
export function cluesOf(act: Act): Clue[] {
  if (act.cls !== "look" && act.cls !== "web") return [];
  const from = act.cls === "web" ? act.title.split(/[/\s]/)[0] || "网上" : (act.files[0] ?? "");
  return act.rows.filter((r) => r.hot && r.text.trim().length > 6).map((r) => ({ file: r.no.includes(":") ? r.no : `${from}${r.no ? `:${r.no}` : ""}`, text: r.text.trim() }));
}

// ---- 动作 ----

const blank = (cls: Cls, more: Partial<Act> = {}): Act => ({
  cls,
  title: "",
  cap: "",
  rows: [],
  ok: true,
  old: [],
  fresh: [],
  rest: [],
  add: 0,
  del: 0,
  created: false,
  live: [],
  tests: null,
  files: [],
  who: "",
  away: false,
  scan: false,
  image: null,
  pushed: false,
  ...more,
});

const codeLines = (s: string): string[] => s.split("\n").filter((l) => l.trim() && !/^\s*(\/\*\*|\*\/|\*|#|\/\/|<!--)\s*$/.test(l));
/** 正经的代码排在注释、import 前面；去掉公共缩进。 */
function telling(lines: string[]): string[] {
  const dull = (l: string) => /^\s*(\*|\/\/|\/\*|#(?!#)|import\b|use\b|<!--)/.test(l);
  const ordered = lines.some((l) => !dull(l)) ? [...lines.filter((l) => !dull(l)), ...lines.filter(dull)] : lines;
  const indent = ordered.reduce((n, l) => Math.min(n, l.length - l.trimStart().length), 99);
  return ordered.map((l) => l.slice(indent));
}
function editOf(path: string, before: string, after: string, created: boolean, cwd: string): Act {
  const old = codeLines(clean(before, cwd));
  const now = codeLines(clean(after, cwd));
  const had = new Set(old);
  const has = new Set(now);
  const gone = old.filter((l) => !has.has(l));
  const came = now.filter((l) => !had.has(l));
  const shown = created ? came : telling(came.length ? came : now);
  return blank("edit", {
    title: shortPath(path),
    files: [baseName(path)],
    old: telling(gone).slice(0, 2),
    fresh: shown.slice(0, 2),
    rest: shown.slice(2, 14),
    add: came.length,
    del: gone.length,
    created,
  });
}
const shortPath = (path: string): string => path.split("/").filter(Boolean).slice(-2).join("/");

const BAD_OUTPUT = /error TS\d+|error\[E\d+|^error:|Traceback|npm ERR|panicked at|BUILD FAILURE|\bFAILED\b/m;
/** 跑出来的结果：测试数、成没成、最后几行（没成就先放报错的）。 */
function withResult(act: Act, item: ToolItem, cwd: string): Act {
  if (item.status === "running") return act;
  const lines = shellOutput(clean(item.output.slice(-SCAN_CHARS), cwd)).filter((l) => l.trim() && l.trim() !== "ok");
  const tests = parseTests(item.output);
  const ok = item.status === "completed" && !tests?.fail && !BAD_OUTPUT.test(item.output);
  const bad = lines.filter((l) => /error|FAILED|panicked|Traceback|Exception|✖|not ok/i.test(l));
  const shown = ok ? lines.slice(-5) : [...new Set([...bad.slice(0, 3), ...lines.slice(-3)])];
  return { ...act, ok, tests: tests ? { pass: tests.pass, fail: tests.fail } : null, rows: shown.map((l) => ({ no: "", text: l.trim(), hot: !ok && bad.includes(l) })) };
}

const FILE = /[\w@.+\-/]*[\w-]+\.(tsx?|jsx?|rs|py|md|json|toml|ya?ml|css|html?|sh|java|go|swift|sql|txt|xml|jsonl|mjs|c|cc|cpp|h|kt|rb|lock|vue)\b/g;
const filesIn = (s: string): string[] => [...new Set((s.match(FILE) ?? []).map((f) => f.replace(/^\.\//, "")))];
const headLine = (s: string): string =>
  (s.replace(/^([A-Z_][A-Z0-9_]*=\S*\s+)+/gm, "").split("\n").find((l) => !/status|--version/.test(l)) ?? s)
    .replace(/\s*(2>&1|2>\/dev\/null|>\s*\/dev\/null).*$/, "")
    .replace(/\s*\|.*$/, "")
    .replace(/<<DOC.*/, "一段脚本")
    .trim();
const messageIn = (s: string): string => /(?:-m|--title)\s+(["'])([\s\S]*?)\1/.exec(s)?.[2]?.split("\n")[0].trim() ?? "";

/** 用脚本 / heredoc 改文件：从正文里找出改的是哪个文件、旧的新的各是什么。 */
function scriptEdits(segment: Segment, docs: string[], cwd: string): Act[] {
  const script = docs.join("\n");
  const out: Act[] = [];
  for (const part of script.split(/(?=^\s*(?:p|path|f|fn|file|P)\s*=\s*(?:Path\()?["'])/m)) {
    const file = /=\s*(?:Path\()?["']/.test(part) ? filesIn(part.split("\n")[0])[0] : undefined;
    if (!file) continue;
    const vars = new Map<string, string>();
    for (const m of part.matchAll(/(\w+)\s*=\s*(?:"""([\s\S]*?)"""|'''([\s\S]*?)'''|"((?:[^"\\\n]|\\.)*)")/g)) if (!vars.has(m[1])) vars.set(m[1], m[2] ?? m[3] ?? m[4] ?? "");
    const pick = (re: RegExp) => [...vars].filter(([k]) => re.test(k)).map(([, v]) => v).join("\n");
    const after = pick(/new|after|entry|add|insert|text|body/i);
    out.push(editOf(file, pick(/old|before/i), after || part.split("\n").slice(1).join("\n"), false, cwd));
  }
  if (out.length) return out.slice(0, 2);
  const target = filesIn(segment.text)[0] ?? cut(headLine(segment.text), 40);
  const act = editOf(target, "", docs[0] ?? "", /^cat/.test(segment.text), cwd);
  return [docs[0] ? act : { ...act, fresh: [headLine(segment.text)], add: 0 }];
}

function shellActs(item: ToolItem, args: Record<string, unknown>, next: string, opt: Options): Act[] {
  const cwd = opt.cwd ?? "";
  const command = clean(typeof args.command === "string" ? args.command : "", cwd);
  const cap = typeof args.description === "string" ? args.description.trim() : "";
  const { segments, docs } = parseCommand(command);
  const minor = (s: Segment) => (s.cls === "look" || s.cls === "wait") && segments.some((o) => o.cls !== "look" && o.cls !== "wait");
  // 看一眼 git 状态、顺手 grep 一下，跟在正事后面的不单演。
  const main = segments.filter((s) => !minor(s));
  const acts: Act[] = [];
  main.forEach((s, i) => {
    const last = i === main.length - 1;
    const files = filesIn(s.text);
    const failed = last && item.status !== "completed" && item.status !== "running";
    if (s.cls === "edit") return void acts.push(...scriptEdits(s, docs, cwd).map((a) => ({ ...a, ok: !failed })));
    // 边等边做事的（`for … sleep 1`）还是在跑；光 `sleep` 才是等。
    if (s.cls === "run" || (s.cls === "wait" && !/^\s*sleep\s+[\d.]+\s*$/.test(command))) {
      const act = blank("run", { title: cut(headLine(s.cls === "wait" ? command : s.text), 46), files });
      return void acts.push(last ? withResult(act, item, cwd) : act);
    }
    if (s.cls === "branch") return void acts.push(blank("branch", { title: /(?:-b|-c|worktree add)\s+(\S+)/.exec(s.text)?.[1] ?? cut(headLine(s.text), 40), ok: !failed }));
    if (s.cls === "commit") return void acts.push(blank("commit", { title: messageIn(s.text) || docs[0]?.split("\n")[0]?.trim() || "提交", ok: !failed }));
    if (s.cls === "send") {
      const before = acts[acts.length - 1];
      const pr = /\/pull\/(\d+)/.exec(item.output)?.[1];
      if (!pr && !failed && before?.cls === "commit" && before.ok) return void (before.pushed = true);
      return void acts.push(blank("send", { title: pr ? `PR #${pr}` : failed ? "没推上去" : "推上去了", cap: messageIn(s.text), ok: !failed }));
    }
    const rows = rowsOf(linesOf(item.output, cwd), next);
    const scan = s.cls === "look" && (/^\s*(rg|grep|egrep|find|ag)\b/.test(s.text) || rows.filter((r) => r.no.includes(":")).length > 2);
    acts.push(blank(s.cls, { title: files.length ? shortPath(files[0]) + (files.length > 1 ? `  等 ${files.length} 个文件` : "") : cut(headLine(s.text), 46), rows, scan, files: files.map(baseName), ok: !failed }));
  });
  if (!acts.length) acts.push(withResult(blank("run", { title: cut(headLine(command) || "一条命令", 46) }), item, cwd));
  if (!acts[0].cap) acts[0].cap = cap;
  // 盘上真变了什么，听 Dock 的，不听猜的。
  const changed = opt.changed?.(item.id);
  const only = acts.length === 1 && acts[0].cls === "edit" ? acts[0] : null;
  if (only && changed?.files.length) {
    only.title = shortPath(changed.files[0].file.path) + (changed.files.length > 1 ? `  等 ${changed.files.length} 个文件` : "");
    only.files = changed.files.map((f) => baseName(f.file.path));
    only.add = changed.added;
    only.del = changed.removed;
  }
  return acts;
}

const OTHER: readonly [RegExp, Cls][] = [
  [/^(list_dir|ls)$/, "look"],
  [/^(ask_user|exit_plan|handoff)/, "ask"],
  [/cua|desktop|computer/, "desk"],
  [/browser|navigate/, "web"],
  [/skill|memory|remember/, "memory"],
  [/send_message|fork|subagent|workflow|project_task|list_agents/, "kid"],
  [/get_task_output|^job|^wait|kill_task/, "wait"],
];
function clsOf(name: string, args: Record<string, unknown>): Cls | "shell" {
  if (drawingOf(name, args)) return "draw";
  if (/memory/.test(name)) return "memory";
  switch (kindOf(name)) {
    case "search":
    case "read":
      return "look";
    case "edit":
    case "write":
      return "edit";
    case "shell":
      return "shell";
    case "todo":
      return "plan";
    case "agent":
      return "kid";
    case "web":
      return "web";
    default:
      return OTHER.find(([re]) => re.test(name))?.[1] ?? "tool";
  }
}

const str = (v: unknown): string => (typeof v === "string" ? v : "");
const objects = (v: unknown): Record<string, unknown>[] => (Array.isArray(v) ? v.filter((o): o is Record<string, unknown> => !!o && typeof o === "object") : []);
/** 工具名给人看：`mcp_figma__get_file` → `figma · get file`。 */
const toolTitle = (name: string): string => name === "search_tool" ? "找合适的工具" : name.replace(/^(mcp|app)_/, "").split("__").map((p) => p.replace(/_/g, " ")).join(" · ");

/** 一次调用演成几个动作。 */
function actsOf(item: ToolItem, next: string, opt: Options): Act[] {
  const { name, args } = called(item);
  const cwd = opt.cwd ?? "";
  const cls = clsOf(name, args);
  if (cls === "shell") return shellActs(item, args, next, opt);
  const ok = item.status === "completed" || item.status === "running";
  const path = clean(filePath(args), cwd);
  const about = str(args.description) || str(args.query) || str(args.url) || str(args.message) || str(args.prompt);
  if (cls === "edit") {
    const act = editOf(path || "一个文件", str(args.old_string), newText(args), kindOf(name) === "write", cwd);
    return [{ ...act, ok, live: codeLines(newText(args)).slice(-9) }];
  }
  if (cls === "look") {
    const scan = kindOf(name) === "search";
    const lines = name === "read_file" ? readRows(clean(item.output.slice(0, SCAN_CHARS), cwd), Number(args.offset) || 1).filter((r) => r.text.trim()).map((r) => ({ no: String(r.n), text: r.text })) : linesOf(item.output, cwd);
    return [blank(cls, { title: scan ? `找 ${cut(str(args.pattern) || str(args.query) || str(args.glob_pattern), 40)}` : shortPath(path) || toolTitle(name), rows: rowsOf(lines, next), scan, ok, files: path ? [baseName(path)] : [] })];
  }
  if (cls === "plan") {
    const mark = (s: string) => (s === "completed" ? "x" : s === "in_progress" ? ">" : "");
    const todos = todoItems(item.output);
    // 没跑完时先按参数里写的来。
    const items = todos.length ? todos : objects(args.todos).map((t) => ({ status: str(t.status), text: str(t.content) || str(t.id) }));
    return [blank(cls, { title: "要做的事", ok, rows: items.slice(0, 9).map((t) => ({ no: mark(t.status), text: t.text, hot: t.status === "in_progress" })) })];
  }
  if (cls === "ask") {
    const q = objects(args.questions)[0] ?? args;
    const options = Array.isArray(q.options) ? q.options.map((o) => (typeof o === "string" ? o : str((o as { label?: unknown })?.label))).filter(Boolean) : [];
    return [blank(cls, { title: str(q.question) || str(args.reason) || "想问你一句", ok, rows: options.slice(0, 5).map((o) => ({ no: "", text: o, hot: item.output.includes(o) })) })];
  }
  if (cls === "draw") {
    const drawing = drawingOf(name, args)!;
    const said = drawing.steps.length ? drawing.steps.map((s) => s.say || s.things.join("、")) : drawing.things;
    return [blank(cls, { title: [drawing.verb, drawing.about].filter(Boolean).join(" "), ok, rows: said.filter(Boolean).slice(-9).map((text, i, all) => ({ no: "", text, hot: i === all.length - 1 })) })];
  }
  const shot = item.images[0];
  const image = shot ? { itemId: item.id, index: shot.index, width: shot.width, height: shot.height } : null;
  const title = cls === "web" ? readableUrls(str(args.url) || str(args.query) || toolTitle(name)) : cls === "kid" || cls === "memory" ? cut(about || str(args.name) || str(args.skill) || path || toolTitle(name), 60) : toolTitle(name);
  // 后台跑的只回一张「已经起来了」的单子，不是结果。
  const away = cls === "kid" && /^Subagent (started in|took longer)/.test(item.output);
  return [blank(cls, { title: cut(title, 70), cap: cls === "tool" || cls === "desk" ? cut(about, 80) : "", who: item.id, away, ok, image, rows: image || away ? [] : name === "web_search" || name === "x_search" ? rowsOf(hitLines(name, item.output), next) : rowsOf(linesOf(cls === "kid" ? item.output.split("<subagent_result>")[0] : item.output, cwd), next) })];
}

// ---- 一轮 ----

export interface Options {
  /** 项目目录：路径去掉这一截。 */
  cwd?: string;
  /** 这次调用在盘上改了什么（Dock 记的）。 */
  changed?: (itemId: string) => CallChanges | null;
  /** 模型还在写参数的调用。 */
  writing?: readonly ToolItem[];
}

/** 同一条、后面那段话也没长出新的一句：不重算（大输出边跑边放时一秒要问十几次）。 */
const memo = new WeakMap<ToolItem, { next: string; changed: CallChanges | null; acts: Act[] }>();
function actsMemo(item: ToolItem, next: string, opt: Options): Act[] {
  const settled = next.slice(0, Math.max(next.lastIndexOf("。"), next.lastIndexOf("\n"), next.lastIndexOf(". ")) + 1) || (next.length > 400 ? next.slice(0, 400) : "");
  const said = opt.writing ? settled : next;
  const changed = opt.changed?.(item.id) ?? null;
  const had = memo.get(item);
  if (had && had.next === said && had.changed === changed) return had.acts;
  const acts = actsOf(item, said, opt);
  memo.set(item, { next: said, changed, acts });
  return acts;
}

/** 一次调用之后，它接着想了、说了什么（到下一次调用为止）。 */
function saidAfter(items: readonly TurnItem[], from: number): string {
  let i = from + 1;
  while (i < items.length && items[i].kind === "tool") i++;
  let out = "";
  for (; i < items.length && items[i].kind !== "tool"; i++) {
    const it = items[i];
    if (it.kind === "reasoning") out += `${visibleReasoningText(it.text)}\n`;
    else if (it.kind === "text") out += `${it.text}\n`;
  }
  return out;
}

const NOTE_CHIP = /\[Image #\d+\]\s*/g;
/** 一段正文长到要写在纸上，不是一句顺嘴的话。 */
const isLong = (text: string): boolean => text.length > 160 || (text.length > 60 && text.includes("\n\n"));

export function compile(turn: Turn, opt: Options = {}): Beat[] {
  const running = turn.status === "running";
  const beats: Beat[] = [];
  const now = turn.endedAt ?? Number.POSITIVE_INFINITY;
  const rel = (at: number) => Math.max(0, at - turn.startedAt);
  let cursor = 0;
  const push = (b: Partial<Beat> & Pick<Beat, "key" | "kind">) => {
    const r0 = b.r0 ?? cursor;
    const r1 = Math.max(r0, b.r1 ?? r0);
    beats.push({ open: false, text: "", think: [], act: null, itemId: b.key, ok: true, ...b, r0, r1 });
    if (Number.isFinite(r1)) cursor = Math.max(cursor, r1);
  };
  const items = turn.items;
  const writing = (opt.writing ?? []).filter((w) => !items.some((i) => i.id === w.id));
  // 正文自己没记时间：从上一件事完，到下一件事开始。
  const startOf = (i: number): number | null => {
    for (let k = i + 1; k < items.length; k++) {
      const it = items[k];
      if (it.kind === "tool" || it.kind === "reasoning") return rel(it.startedAt);
    }
    return turn.endedAt === null ? null : rel(turn.endedAt);
  };
  const lastSaid = items.reduce((k, it, i) => (it.kind === "text" && it.text.trim() ? i : it.kind === "tool" || it.kind === "reasoning" ? -1 : k), -1);

  // 后面只跟着看不见的（系统提醒、批准记录）：它还是最后一件事。
  const lastStep = items.reduce((k, it, i) => (it.kind === "tool" || it.kind === "text" || it.kind === "reasoning" || it.kind === "user" ? i : k), -1);
  items.forEach((item, i) => {
    const tail = i === lastStep && !writing.length;
    if (item.kind === "user") {
      const text = plain(item.text.replace(NOTE_CHIP, "")) || (item.attachments.length ? "（一张图）" : "");
      return push({ key: item.id, kind: "note", text, itemId: item.id });
    }
    if (item.kind === "agentMessage" && item.to === null) {
      return push({ key: item.id, kind: "act", itemId: item.id, act: blank("back", { who: item.from, title: firstLine(item.text, 60) || "做完了", ok: !item.interrupted, rows: plain(item.text).split("\n").filter((l) => l.trim()).slice(0, 8).map((text) => ({ no: "", text, hot: false })) }) });
    }
    if (item.kind === "reasoning") {
      const text = visibleReasoningText(item.text);
      const open = running && item.endedAt === null && tail;
      if (!open && !text.trim()) return;
      const end = item.endedAt ?? (Number.isFinite(now) ? now : item.startedAt);
      return push({ key: item.id, kind: "think", open, text: open ? thoughtLine(text) : "", think: open ? [] : pickThoughts(text, (end - item.startedAt) / 1000), r0: rel(item.startedAt), r1: open ? rel(item.startedAt) : rel(end), itemId: item.id });
    }
    if (item.kind === "text") {
      if (!item.text.trim()) return;
      const open = running && tail;
      const told = open ? isLong(item.text) : !running && i === lastSaid;
      return push({ key: item.id, kind: told ? "tell" : "say", open, text: item.text, r1: open ? cursor : (startOf(i) ?? cursor), itemId: item.id });
    }
    if (item.kind !== "tool") return;
    const open = running && item.status === "running";
    const acts = actsMemo(item, saidAfter(items, i), opt);
    // 上一件事完了到它开始之间是模型在写这次调用：算在它头上，进度条不留空。
    const a = Math.min(rel(item.startedAt), cursor);
    const b = open ? a : rel(item.endedAt ?? item.startedAt);
    acts.forEach((act, k) => push({ key: `${item.id}:${k}`, kind: "act", act, open, ok: act.ok, r0: a + ((b - a) * k) / acts.length, r1: a + ((b - a) * (k + 1)) / acts.length, itemId: item.id }));
  });

  for (const w of writing) {
    const { name, args } = called(w);
    const cls = clsOf(name, args);
    const start = rel(w.startedAt);
    if (cls === "edit" || cls === "draw") push({ key: `${w.id}:0`, kind: "act", open: true, act: actsOf(w, "", opt)[0], itemId: w.id, r0: start });
    // 一大段脚本：看得见它在写。短命令一眨眼就写完，接着想就行。
    else if (cls === "shell" && str(args.command).length > 160) push({ key: `${w.id}:w`, kind: "act", open: true, act: blank("edit", { title: "写一段脚本", cap: str(args.description), live: codeLines(clean(str(args.command), opt.cwd ?? "")).slice(-9), created: true }), itemId: w.id, r0: start });
  }
  if (running) {
    if (!beats.some((b) => b.open)) push({ key: `idle:${items.length}`, kind: "idle", open: true });
  } else if (turn.status === "failed") push({ key: "end", kind: "end", ok: false, text: turn.error ?? "出错了", r1: rel(turn.endedAt ?? turn.startedAt) });
  else if (lastSaid < 0) push({ key: "end", kind: "end", ok: turn.status === "completed", text: turn.status === "cancelled" ? "停在这里了" : "这一轮没有留下话", r1: rel(turn.endedAt ?? turn.startedAt) });
  return beats;
}
