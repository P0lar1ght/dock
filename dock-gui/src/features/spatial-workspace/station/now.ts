// 一轮对话此刻演成工位上的哪一幕：只留「一样东西 + 一个会变的真数据」。镜头怎么切用 1D 动画那套 compile，这里只管收小。
// 走过的步子收成脚印（同一类并起来）；停下来的那一轮收成一张成果单。
// 纯函数。测试在 dock-gui/test/station.test.ts。

import type { ThreadState, Turn, TurnItem } from "dock-core";
import { baseName, called, filePath, kindOf, newText, parseTests, termLines, type ToolItem } from "../one-d/acts.ts";
import { compile, plain, type Act, type Beat, type Cls } from "../theater/compile.ts";
import { deskMoves, look, nothing, say, webMoves, type Move, type Seen } from "./moves.ts";

export type Kind = "note" | "think" | "say" | "look" | "scan" | "edit" | "run" | "web" | "desk" | "plan" | "kid" | "memory" | "wait" | "ask" | "tool";

export interface Shot {
  itemId: string;
  index: number;
  width: number;
  height: number;
}
export interface Scene {
  /** 同一件事一直是同一个 key：参数在写、在跑、跑完都是它。 */
  key: string;
  kind: Kind;
  /** 还没完。 */
  open: boolean;
  ok: boolean;
  /** 真实里什么时候开始（毫秒时间戳）、花了多久（没完是 null）。 */
  at: number;
  took: number | null;
  /** 一句人话：在干什么。 */
  cap: string;
  /** 标题右边的数：几处、+3 −1、多少字。 */
  right: string;
  rows: { text: string; hot: boolean }[];
  /** 一起做的几样（一起看 5 个文件）。 */
  names: string[];
  /** 改文件：最说明问题的一行旧的、一两行新的；一共加减几行。 */
  old: string;
  fresh: string[];
  add: number;
  del: number;
  /** 模型正在写的最后几行（改文件、回你的话）。 */
  live: string[];
  tests: { pass: number; fail: number } | null;
  /** 想的那句、命令的最后一行、你说的话。 */
  text: string;
  moves: Move[];
  shot: Shot | null;
  /** 浏览器：网站；桌面：窗口名。 */
  place: string;
}
/** 一串脚印：同一类连着做了几步。 */
export interface Run {
  kind: Kind;
  n: number;
  /** 最后那步没成。 */
  bad: boolean;
}
export interface Now {
  scene: Scene | null;
  /** 上一件事完了，模型还没开始下一件。 */
  idle: boolean;
  /** 他是看着什么想的：前面标过的那一行。 */
  clue: string;
  runs: Run[];
  /** 更早的、没列出来的步数。 */
  before: number;
}

const han = (s: string) => /[\u4e00-\u9fff]/.test(s);
const cells = (s: string) => [...s].reduce((n, c) => n + (c.charCodeAt(0) > 0x2e7f ? 2 : 1), 0);
export function clip(s: string, n: number): string {
  let w = 0;
  let out = "";
  for (const c of s) {
    w += cells(c);
    if (w > n) return `${out.slice(0, -1)}…`;
    out += c;
  }
  return out;
}
const base = (p: string) => baseName(p.trim().split(/\s/)[0]);

// ---- 说成人话 ----

/** 常用命令的说法：认得出的说人话，认不出的才露命令名。 */
const PLAIN: readonly [RegExp, (m: RegExpExecArray) => string][] = [
  [/\b(nextest|cargo test|npm test|npm run test|pytest|vitest|jest|playwright test|go test|node --test)\b/, () => "跑测试"],
  [/\b(tsc|typecheck|mypy|pyright|cargo check)\b/, () => "查一遍类型"],
  [/\b(clippy|eslint|ruff|cargo fmt|prettier)\b/, () => "检查写法"],
  [/\b(npm|pnpm|yarn|cargo|vite|make|docker)\b[^|;&]*\bbuild\b/, () => "打个包"],
  [/\b(npm ci|npm i|npm install|pnpm i|pnpm install|pip install|uv sync|cargo add|brew install)\b/, () => "装依赖"],
  [/\b(?:pkill|kill)\b/, () => "把开着的关掉"],
  [/\b(?:pgrep|lsof)\b|\bps\s+-/, () => "看它还在不在跑"],
  [/\b(?:curl|wget)\b[^|;&]*?https?:\/\/([^/\s"']+)/, (m) => `连一下 ${clip(m[1], 22)}`],
  [/\bgh (?:pr|run|issue|api)\b/, () => "看看 GitHub 上"],
  [/\bgit (?:status|diff|log|show)\b/, () => "看看改了什么"],
  [/http\.server|\bnpm run dev\b|\bvite\b(?! build)|\bserve\b/, () => "起个本机服务"],
  [/\bdocker\b/, () => "动一下容器"],
  [/\b(?:python3?|node|bash|sh)\s+(?:-\S+\s+)*([\w./-]+\.\w+)/, (m) => `跑 ${clip(base(m[1]), 24)}`],
];

/** 它自己写的中文说明最好；没有就「在做什么 + 对着什么」，不把整条命令搬上来。 */
function caption(a: Act, kind: Kind, n: number, command: string): string {
  if (han(a.cap) && cells(a.cap) <= 34) return a.cap;
  if (command && kind === "run")
    for (const [re, tell] of PLAIN) {
      const m = re.exec(command);
      if (m) return tell(m);
    }
  const file = base(a.files.length ? a.files[0] : a.title);
  const named = /\.\w+$/.test(file);
  switch (kind) {
    case "look":
      return n > 1 ? `一起看 ${n} 个文件` : named ? `看 ${clip(file, 24)}` : "看看输出";
    case "scan":
      return /^找 /.test(a.title) ? clip(a.title, 26) : n > 1 || !named ? "到处找一找" : `在 ${clip(file, 20)} 里找`;
    case "edit":
      return `${a.created ? "写" : "改"} ${clip(file, 24)}`;
    case "run":
      if (a.cls === "commit") return "提交";
      if (a.cls === "send") return "推上去";
      if (a.cls === "branch") return "换分支";
      return `跑 ${clip(
        a.title
          .replace(/\s+2?>.*$/, "")
          .split(/\s+/)
          .filter((w) => !w.startsWith("-"))
          .slice(0, 3)
          .join(" "),
        24,
      )}`;
    case "memory":
      return "翻翻以前记的";
    case "plan":
      return "理一理要做的";
    case "ask":
      return "想问你一句";
    case "wait":
      return "等结果";
    case "kid":
      return clip(a.cls === "back" ? "派出去的回来了" : `派人：${a.title}`, 30);
    default:
      return clip(a.title, 30);
  }
}

// ---- 改动里挑一两行 ----

/** 没什么可看的行：只有括号、注释、import、网页开头那几样。 */
const DULL = /^\s*(\/\/|\*|\/\*|#\s|import\b|from\b|use\b|<!|<\/?(html|head|meta|body|style|script|title)\b|\{?\/\*)/;
const dull = (l: string) => !/[\w\u4e00-\u9fff]{2}/.test(l) || DULL.test(l);
/** 太长的一行只留变了的那一截。 */
function near(line: string, other: string): string {
  const s = line.trim();
  const o = other.trim();
  let i = 0;
  while (i < s.length && s[i] === o[i]) i++;
  return cells(s) > 34 && i > 14 && i < s.length ? `…${s.slice(i - 8)}` : s;
}
export function keyLines(a: Pick<Act, "old" | "fresh" | "rest">): { old: string; fresh: string[] } {
  const old = a.old.find((l) => !dull(l)) ?? "";
  const all = [...a.fresh, ...a.rest];
  const good = all.filter((l) => !dull(l)).slice(0, 2);
  const fresh = good.length ? good : all.slice(0, 1);
  return { old: old && near(old, fresh[0] ?? ""), fresh: fresh.map((l, i) => (i ? l.trim() : near(l, old))) };
}

// ---- 一幕 ----

const KIND: Partial<Record<Cls, Kind>> = { look: "look", edit: "edit", run: "run", branch: "run", commit: "run", send: "run", web: "web", desk: "desk", plan: "plan", memory: "memory", ask: "ask", kid: "kid", back: "kid", wait: "wait" };
const isWeb = (name: string) => /browser__|^browser_/.test(name);
const isDesk = (name: string) => /cua-driver__/.test(name);
/** `use_tool` 包着的：拿里面真正的那次。 */
const real = (item: Pick<ToolItem, "name" | "arguments">) => called(item);
const toolOf = (name: string) => name.split("__").pop() ?? name;
const some = (m: Move[]): Move[] => (m.length ? m : [{ do: "look", target: "", text: "", at: null, many: false }]);

/** 往回找最近几次读界面的结果：元素编号查得出名字，坐标折得成位置。 */
function seenBefore(items: readonly TurnItem[], end: number, mine: (name: string) => boolean): Seen {
  const found: string[] = [];
  for (let i = end - 1; i >= 0 && end - i < 80 && found.length < 2; i--) {
    const it = items[i];
    if (it.kind === "tool" && mine(real(it).name) && /\[\d+\] AX|\[ref=/.test(it.output)) found.unshift(it.output.slice(0, 60_000));
  }
  return found.reduce((s, o) => look(o, s), nothing());
}
/** 那边最近的一张截图。 */
function shotBefore(items: readonly TurnItem[], end: number, mine: (name: string) => boolean): Shot | null {
  for (let i = Math.min(end, items.length - 1); i >= 0 && end - i < 80; i--) {
    const it = items[i];
    if (it.kind !== "tool" || !it.images.length || !mine(real(it).name)) continue;
    const img = it.images[it.images.length - 1];
    return { itemId: it.id, index: img.index, width: img.width, height: img.height };
  }
  return null;
}
function siteBefore(items: readonly TurnItem[], end: number): string {
  for (let i = Math.min(end, items.length - 1); i >= 0 && end - i < 80; i--) {
    const it = items[i];
    if (it.kind !== "tool") continue;
    const c = real(it);
    if (!isWeb(c.name)) continue;
    const open = webMoves(toolOf(c.name), c.args, nothing()).find((m) => m.do === "open" && m.target && m.target !== "刷新");
    if (open) return open.target;
  }
  return "";
}

const FOR_MODEL = /^(Use the job|\[Command moved|job_id:|The command is still)/;
/** 命令输出里给人看的最后一行。 */
function lastLine(output: string): string {
  const lines = termLines(output);
  for (let i = lines.length - 1; i >= 0 && i >= lines.length - 12; i--) {
    const l = lines[i].trim();
    if (l && !FOR_MODEL.test(l) && !/^[-=_*\s]+$/.test(l) && !/^exit (exit status|code)/i.test(l)) return l;
  }
  return "";
}

/** 只看最后这么多条：前面的早演过了。 */
const TAIL = 12;

export function nowOf(turn: Turn | undefined, writing: readonly ToolItem[] = [], outputOf: (id: string) => string | null = () => null, cwd = ""): Now {
  const none: Now = { scene: null, idle: false, clue: "", runs: [], before: 0 };
  if (!turn || turn.status !== "running") return none;
  const items = turn.items;
  const from = Math.max(0, items.length - TAIL);
  // 跑着的命令：会话里还没有输出，用推过来的。
  const tail = items.slice(from).map((it) => {
    const live = it.kind === "tool" && it.status === "running" ? outputOf(it.id) : null;
    return live === null ? it : ({ ...it, output: live } as TurnItem);
  });
  const beats = compile({ ...turn, items: tail }, { cwd, writing });
  const byId = new Map<string, TurnItem>([...tail, ...writing].map((it) => [it.id, it]));
  const at = new Map(items.map((it, i) => [it.id, i]));
  let scene: Scene | null = null;
  let clue = "";
  for (const b of beats) {
    if (b.kind === "idle" || b.kind === "end") continue;
    const s = sceneOf(b, turn, items, byId, at, outputOf);
    if (!s) continue;
    const hot = s.rows.find((r) => r.hot && r.text.trim().length > 15);
    if (hot) clue = hot.text.trim();
    // 一起发的、连着的同一类：叠成一摞，还是同一幕。
    if (scene && s.kind === scene.kind && (s.kind === "look" || s.kind === "scan" || s.kind === "memory") && scene.took !== null && s.at - (scene.at + scene.took) < 1500) {
      const names: string[] = [...scene.names, ...s.names];
      scene = { ...s, key: scene.key, at: scene.at, took: s.took === null ? null : s.at + s.took - scene.at, names, rows: s.rows.length ? s.rows : scene.rows, cap: han(s.cap) && s.names.length && !/^(看|在|找)/.test(s.cap) ? s.cap : s.kind === "look" ? `一起看 ${names.length} 个文件` : s.kind === "scan" ? "到处找一找" : s.cap };
      continue;
    }
    scene = s;
  }
  const idle = beats[beats.length - 1]?.kind === "idle";
  return { scene, idle, clue, ...trail(items, scene) };
}

function sceneOf(b: Beat, turn: Turn, items: readonly TurnItem[], byId: Map<string, TurnItem>, index: Map<string, number>, outputOf: (id: string) => string | null): Scene | null {
  const start = turn.startedAt + b.r0;
  const s: Scene = { key: b.key, kind: "tool", open: b.open, ok: b.ok, at: start, took: b.open ? null : b.r1 - b.r0, cap: "", right: "", rows: [], names: [], old: "", fresh: [], add: 0, del: 0, live: [], tests: null, text: "", moves: [], shot: null, place: "" };
  if (b.kind === "note") return { ...s, kind: "note", text: clip(b.text.replace(/\s+/g, " "), 90) };
  if (b.kind === "think") return { ...s, kind: "think", text: b.open ? b.text : (b.think[0] ?? "") };
  if (b.kind === "say" || b.kind === "tell") {
    const text = plain(b.text);
    return { ...s, kind: "say", cap: "回你的话", right: `${[...text.replace(/\s/g, "")].length} 字`, live: [text.slice(-400)] };
  }
  const a = b.act;
  if (!a) return null;
  const item = byId.get(b.itemId);
  const tool = item?.kind === "tool" ? item : null;
  const call = tool ? real(tool) : null;
  if (tool && call && (isWeb(call.name) || isDesk(call.name))) {
    const web = isWeb(call.name);
    const mine = web ? isWeb : isDesk;
    const here = index.get(tool.id) ?? items.length;
    const seen = seenBefore(items, here, mine);
    const name = toolOf(call.name);
    const moves = some(web ? webMoves(name, call.args, seen) : deskMoves(name, call.args, seen));
    const title = typeof call.args.title === "string" ? call.args.title.trim() : "";
    const cap = title && cells(title) <= 40 ? title : name === "list_windows" ? "看看开着哪些窗口" : say(moves[0]);
    const place = web ? siteBefore(items.length > here ? items : [...items, tool], here) : (tool.output ? look(tool.output.slice(0, 60_000), seen) : seen).window;
    return { ...s, kind: web ? "web" : "desk", cap, moves, shot: shotBefore(items, here, mine), place };
  }
  const kind: Kind = call?.name === "bash" && a.cls === "web" ? "run" : a.cls === "look" && a.scan ? "scan" : (KIND[a.cls] ?? "tool");
  const command = call?.name === "bash" && typeof call.args.command === "string" ? call.args.command : "";
  Object.assign(s, { kind, cap: caption(a, kind, 1, command), rows: a.rows.map((r) => ({ text: r.text, hot: r.hot })), names: [a.files.length ? baseName(a.files[0]) : base(a.title)], add: a.add, del: a.del });
  if (kind === "edit") {
    const writing = b.open && a.live.length > 0;
    const lines = tool ? newText(real(tool).args).split("\n").length : a.live.length;
    Object.assign(s, writing ? { live: a.live.slice(-3), add: lines, right: `写到第 ${lines} 行` } : { ...keyLines(a), right: a.add || a.del ? [a.add ? `+${a.add}` : "", a.del ? `−${a.del}` : ""].filter(Boolean).join(" ") : "" });
  }
  if (kind === "run") {
    const out = tool ? (outputOf(tool.id) ?? tool.output) : "";
    const tests = parseTests(out);
    s.tests = tests && tests.pass + tests.fail > 0 ? { pass: Math.max(0, tests.pass), fail: Math.max(0, tests.fail) } : null;
    s.text = /^\[Command moved to background\]/.test(out) ? "放到后台跑着，不等它" : lastLine(out);
  }
  if (kind === "scan") s.right = b.open ? "" : a.rows.length ? `${a.rows.length}${a.rows.length >= 12 ? "+" : ""} 处` : "没找到";
  return s;
}

// ---- 脚印 ----

const kinds = new WeakMap<TurnItem, Kind[]>();
/** 这次调用算哪几步（一条命令里连着做几样的，各算各的）。只看参数，不扫输出。 */
function stepsOf(item: ToolItem): Kind[] {
  const had = kinds.get(item);
  if (had) return had;
  const { name } = real(item);
  let out: Kind[];
  if (isWeb(name)) out = ["web"];
  else if (isDesk(name)) out = ["desk"];
  else {
    const solo = { id: "s", status: "completed", error: null, startedAt: 0, endedAt: 1, items: [{ ...item, output: "", status: "completed", images: [] }] } as Turn;
    out = compile(solo)
      .filter((b) => b.act)
      .map((b) => (name === "bash" && b.act!.cls === "web" ? "run" : b.act!.cls === "look" && b.act!.scan ? "scan" : (KIND[b.act!.cls] ?? "tool")));
    // 同一条命令里重复的同一类只算一步。
    out = out.filter((k, i) => k !== out[i - 1]);
  }
  kinds.set(item, out);
  return out;
}
/** 最多列几串。 */
const RUNS = 5;
export function trail(items: readonly TurnItem[], scene: Scene | null): { runs: Run[]; before: number } {
  const runs: Run[] = [];
  const now = scene?.key.replace(/:\w+$/, "") ?? "";
  for (const it of items) {
    // 正在演的那一步还没踩下去。
    if (it.kind !== "tool" || it.status === "running" || it.id === now) continue;
    const bad = it.status === "failed" || it.status === "denied";
    for (const kind of stepsOf(it)) {
      const last = runs[runs.length - 1];
      if (last?.kind === kind) {
        last.n++;
        last.bad = bad;
      } else runs.push({ kind, n: 1, bad });
    }
  }
  return { runs: runs.slice(-RUNS), before: runs.slice(0, -RUNS).reduce((n, r) => n + r.n, 0) };
}

// ---- 成果单 ----

export interface Result {
  text: string;
  /** 改过的文件名（去重）。 */
  files: string[];
  steps: number;
  took: number | null;
}
const results = new WeakMap<Turn, Result>();
/** 停下来的最后一轮留下了什么；没有对话、还在跑的回 null。 */
export function resultOf(thread: ThreadState): Result | null {
  const turn = thread.turns[thread.turns.length - 1];
  if (!turn || turn.status === "running") return null;
  const had = results.get(turn);
  if (had) return had;
  const files = new Set<string>();
  let steps = 0;
  let text = "";
  for (const it of turn.items) {
    if (it.kind === "text" && it.text.trim()) text = it.text;
    if (it.kind !== "tool") continue;
    steps++;
    const { name, args } = real(it);
    const k = kindOf(name);
    if ((k === "edit" || k === "write") && it.status === "completed" && filePath(args)) files.add(baseName(filePath(args)));
  }
  const out: Result = { text: gist(text), files: [...files], steps, took: turn.endedAt === null ? null : turn.endedAt - turn.startedAt };
  results.set(turn, out);
  return out;
}
/** 回复的头一两句：头一行只是「结果如下：」就把后面两条接上。 */
export function gist(text: string): string {
  const lines = plain(text)
    .split("\n")
    .map((l) => l.replace(/^\s*(?:[-•*]|\d+[.)])\s+/, "").trim())
    .filter((l) => l && !/^[|\-\s:]+$/.test(l));
  const [first = "", ...rest] = lines;
  return (/[：:]$/.test(first) ? `${first}${rest.slice(0, 2).join("；")}` : first).replace(/\s*\|\s*/g, " ").slice(0, 160);
}
