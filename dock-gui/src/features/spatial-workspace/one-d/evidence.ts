// 一轮说完之后：回复里的哪句话，对得上刚才的哪次调用。只按字面对（文件名、命令、测试数），
// 不猜意思，不改模型的提示词；对不上就不画。纯函数，测试在 dock-gui/test/one-d.test.ts。

import type { TurnItem } from "dock-core";
import { called, filePath, kindOf, looksLikeTest, parseTests, pattern, type ToolItem } from "./acts.ts";

/** 回复里的一处：第几段文字节点里的哪几个字，由画的人换算（这里只管纯文本）。 */
export interface Evidence {
  /** 哪次调用；`null` = 它自己说没验证过。 */
  item: ToolItem | null;
  /** 在 `text` 里的起止。 */
  start: number;
  end: number;
}

/** 一轮最多挂这么多张。 */
export const MAX_EVIDENCE = 5;

const SENTENCE = /[^。！？!?；;\n]+[。！？!?；;]?/g;
const CLAUSE = /[^，,]+/g;
/** 它自己说没做验证的话。要有「测 / 跑 / 试 / 验证」这类动词，「没改别的」这种不算。 */
const UNVERIFIED = /(没有?|未|尚未|还没有?)(能)?(在[^，。；\n]{1,16}(里|上|中))?(实际|真机|手动|完整|单独)?(测|跑|试|验证|验过|核实|复现)(?!到|出问题)|(not|n't|never) (been )?(tested|verified|run|tried)|untested|unverified/i;

/** 回复里写路径长短不一：`/a/b/c.ts`、`b/c.ts`、`c.ts` 都认，先认长的。 */
function pathTokens(path: string): string[] {
  const parts = path.split("/").filter(Boolean);
  return [path, ...parts.map((_, i) => parts.slice(i).join("/"))].slice(0, 12).concat(parts.length > 11 ? parts.slice(-1) : []);
}

/** `files`：`tokens` 里哪几个是文件、是哪个文件（一条命令能改好几个）。 */
type Fact = { item: ToolItem; tokens: string[]; rank: number; tests: { pass: number; fail: number } | null; files?: Map<string, string> };

function factOf(item: ToolItem, order: number, touched: readonly string[]): Fact | null {
  if (item.status !== "completed" && item.status !== "failed") return null;
  const { name, args } = called(item);
  const kind = kindOf(name);
  const command = typeof args.command === "string" ? args.command.trim() : "";
  // 同一句话对得上好几次：先认改动和测试，再认读过、搜过的；同类的认最后那次。
  switch (kind) {
    case "edit":
    case "write": {
      // 没改成的排在改成的后面、读过的前面：说「改好了」其实没成的，亮出来的就是那次失败。
      const path = filePath(args);
      return path ? { item, tokens: pathTokens(path), rank: (item.status === "failed" ? 1800 : 3000) + order, tests: null } : null;
    }
    case "shell": {
      const tests = parseTests(item.output);
      const test = tests?.done || looksLikeTest(command);
      const tokens = command && command.length <= 80 ? [command.replace(/\s+/g, " ")] : [];
      // 命令改的文件：说到那个文件，依据就是这条命令。排在编辑工具后面。
      if (touched.length > 0 && !test) return changedFact(item, tokens, touched, 2500 + order);
      return { item, tokens, rank: (test ? 4000 : 2000) + order, tests: tests?.done ? { pass: tests.pass, fail: tests.fail } : test ? { pass: -1, fail: -1 } : null };
    }
    case "read": {
      const path = filePath(args);
      return path ? { item, tokens: pathTokens(path), rank: 1000 + order, tests: null } : null;
    }
    case "search": {
      const p = pattern(args);
      return p.length >= 3 ? { item, tokens: [p], rank: order, tests: null } : null;
    }
    case "web": {
      const url = typeof args.url === "string" ? args.url : "";
      return url ? { item, tokens: [url, url.replace(/\/$/, "")], rank: 1500 + order, tests: null } : null;
    }
    default:
      return touched.length > 0 ? changedFact(item, [], touched, 2500 + order) : null;
  }
}

function changedFact(item: ToolItem, tokens: string[], touched: readonly string[], rank: number): Fact {
  const files = new Map(touched.flatMap((path) => pathTokens(path).map((t) => [t, path] as const)));
  return { item, tokens: [...tokens, ...files.keys()], rank, tests: null, files };
}

/** 整个词命中：`a.ts` 不认成 `data.ts` 里的那一截。 */
function find(sentence: string, token: string): number {
  if (token.length < 3) return -1;
  let at = sentence.indexOf(token);
  while (at >= 0) {
    const before = sentence[at - 1] ?? "";
    const after = sentence[at + token.length] ?? "";
    if (!/[\w./-]/.test(before) && !/[\w-]/.test(after)) return at;
    at = sentence.indexOf(token, at + 1);
  }
  return -1;
}

/** 这句话在说测试结果：写了过 / 挂了几个，或者明说测试过了、挂了。 */
function talksTests(sentence: string, tests: { pass: number; fail: number }): boolean {
  if (!/测试|用例|tests?\b/i.test(sentence) && !/\d+\s*(个|项|条)?\s*(全过|都过|通过|passed)/i.test(sentence)) return false;
  if (tests.pass >= 0 && new RegExp(`(^|\\D)(${tests.pass}|${tests.pass + tests.fail})(\\D|$)`).test(sentence)) return true;
  return /全过|都过|通过|过了|挂了|失败|没过|pass|fail/i.test(sentence);
}

/**
 * 回复的纯文本 + 这一轮的条目 → 哪句对哪次调用，按出现顺序。
 * `touchedBy`：一次调用（命令、别的工具）跑的时候改了哪些文件。
 */
export function evidenceOf(text: string, items: readonly TurnItem[], touchedBy: (itemId: string) => readonly string[] = () => []): Evidence[] {
  const facts = items
    .filter((i): i is ToolItem => i.kind === "tool")
    .map((i, order) => factOf(i, order, touchedBy(i.id)))
    .filter((f): f is Fact => f !== null)
    .sort((a, b) => b.rank - a.rank);
  // 只有最后一次测试算数：前面跑挂了、后来又跑过的，不拿旧的来配「都过了」。
  const lastTest = facts.find((f) => f.tests);
  const used = new Set<string>();
  /** 同一个文件只配一次：改了三回的文件，三句话都提到也只挂最后那次。 */
  const files = new Set<string>();
  const out: Evidence[] = [];
  let flagged = 0;
  for (const m of text.matchAll(SENTENCE)) {
    const sentence = m[0];
    if (sentence.trim().length < 4) continue;
    const base = m.index;
    /** 这一句里已经标了的几段：同一段字不标两回。 */
    const taken: [number, number][] = [];
    const put = (item: ToolItem | null, start: number, end: number) => {
      taken.push([start, end]);
      out.push({ item, start: base + start, end: base + end });
    };
    // 「测过没有」按分句认：「测试 8 个全过，真机没验证过」是两件事。
    for (const c of sentence.matchAll(CLAUSE)) {
      const start = c.index + c[0].length - c[0].trimStart().length;
      const clause = c[0].trim();
      const end = start + clause.length;
      if (UNVERIFIED.test(clause)) {
        // 「没测的」这种小标题不算；两处以上只标前两处：一段「没做的」清单不用每条都挂一张。
        if (clause.length === sentence.trim().length && clause.length < 7 && !/[。！？!?]$/.test(clause)) continue;
        if (flagged++ < 2) put(null, start, end);
      } else if (lastTest?.tests && !used.has(lastTest.item.id) && talksTests(clause, lastTest.tests)) {
        used.add(lastTest.item.id);
        put(lastTest.item, start, end);
      }
    }
    for (const f of facts) {
      if (used.has(f.item.id) || (f.tests && f !== lastTest)) continue;
      const file = filePath(called(f.item).args);
      if (file && files.has(file)) continue;
      for (const t of f.tokens) {
        const start = find(sentence, t);
        if (start < 0) continue;
        const end = start + t.length;
        if (taken.some(([a, b]) => start < b && end > a)) continue;
        const named = file || f.files?.get(t);
        // 这个文件已经配过更要紧的一次了：看这条命令还改了句子里别的什么。
        if (named && files.has(named)) continue;
        used.add(f.item.id);
        if (named) files.add(named);
        put(f.item, start, end);
        break;
      }
    }
    if (out.length >= MAX_EVIDENCE) break;
  }
  out.sort((a, b) => a.start - b.start);
  return out.slice(0, MAX_EVIDENCE);
}
