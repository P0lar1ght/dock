// 工作流流程图的语义：把 Dock 给的节点（rhai/outline、workflow/outline）排成一步一步、换成人话。
// 说明都来自脚本（`// @flow`、`title`、阶段的 `detail`），这里不碰脚本文本；没写的给通用说法。
// 纯函数，测试在 test/workflow-model.test.ts。
import type { AgentSpec, FlowNode, FlowOutline } from "../plugins/outline";

export interface Selection {
  node: FlowNode;
  spec?: AgentSpec;
}

type BranchNode = Extract<FlowNode, { type: "branch" }>;
type LoopNode = Extract<FlowNode, { type: "loop" }>;

/** 日志不算步骤：只在「判断细节」里当旁注。 */
export const significant = (node: FlowNode) => node.type !== "log";

/** 走到这一步 run 就收尾了。Dock 没有 resume：`await_user` 和 `pause` 一样带话收尾。 */
export function isTerminal(node: FlowNode): boolean {
  return node.type === "finish" || node.type === "stop" || node.type === "gate";
}

/** 有运行时才知道的值（`phase(stage)` → `{stage}`）。 */
export const isTemplated = (text: string) => /\{[^{}]*\}/.test(text);

// ---- 分步 ----

export interface Cond {
  text: string;
  /** 走的是「不成立」那一支。 */
  negated: boolean;
  note: string | null;
  line: number | null;
}

/** 一整步都套在条件或循环里。 */
export type Within = { kind: "when"; conds: Cond[]; node: BranchNode } | { kind: "loop"; hint: string; note: string | null; node: LoopNode };

export interface Section {
  /** `null`：第一个 `phase()` 之前，或套着的块结束后接着的那几步。 */
  title: string | null;
  detail: string;
  /** 从 1 起，按图上的先后，不跳号。没标题、标题运行时才定的没有。 */
  no: number | null;
  within: Within[];
  nodes: FlowNode[];
}

/**
 * 按 `phase()` 切成一步一步。写在「仅当…」或循环里的 `phase()` 也提到主线上（带上条件），
 * 不然主线的编号会从 1 跳到 3，中间那步藏在框里。
 */
export function sectionsOf(outline: FlowOutline): Section[] {
  const details = new Map((outline.meta?.phases ?? []).map((p) => [p.title, p.detail]));
  const sections: Section[] = [];
  const open = (title: string | null, within: Within[]) => {
    sections.push({ title, detail: (title && details.get(title)) || "", no: null, within, nodes: [] });
  };
  const walk = (nodes: FlowNode[], within: Within[]) => {
    for (const node of nodes) {
      const current = sections[sections.length - 1];
      if (node.type === "phase") {
        open(node.title, within);
        continue;
      }
      const block = promoted(node);
      if (block) {
        walk(block.body, [...within, block.within]);
        continue;
      }
      if (!current || (significant(node) && current.within !== within)) open(null, within);
      sections[sections.length - 1].nodes.push(node);
    }
  };
  walk(outline.nodes, []);

  const kept = sections.filter((s) => s.title !== null || s.nodes.some(significant));
  // 开头只有「没给参数就停下」这类检查：并进第一步，不单列一格「开始」。
  const [first, second] = kept;
  if (first && second && first.title === null && second.title !== null && !second.within.length && first.nodes.every(isCheck)) {
    second.nodes = [...first.nodes, ...second.nodes];
    kept.shift();
  }
  const numbers = new Map<string, number>();
  for (const section of kept) {
    if (section.title === null || isTemplated(section.title)) continue;
    if (!numbers.has(section.title)) numbers.set(section.title, numbers.size + 1);
    section.no = numbers.get(section.title) ?? null;
  }
  return kept;
}

const isCheck = (node: FlowNode) => !significant(node) || node.type === "file" || exitOf(node) !== null;

const hasPhase = (nodes: FlowNode[]): boolean => nodes.some((n) => n.type === "phase" || promoted(n) !== null);

function promoted(node: FlowNode): { within: Within; body: FlowNode[] } | null {
  if (node.type === "loop") return hasPhase(node.body) ? { within: { kind: "loop", hint: node.hint, note: node.note, node }, body: node.body } : null;
  if (node.type !== "branch") return null;
  const guard = guardOf(node);
  return guard && hasPhase(guard.body) ? { within: { kind: "when", conds: guard.conds, node }, body: guard.body } : null;
}

// ---- 分支的几种画法 ----

export interface Exit {
  cond: Cond;
  /** 出口：complete / pause / return / throw。 */
  end: FlowNode;
  /** 出去前写的 scratch 文件（多半是报告）。 */
  file: string | null;
}

const condOf = (node: BranchNode, negated: boolean): Cond => ({ text: node.cond, negated, note: node.note, line: node.line });

/** `if 条件 { …; complete(…) }`、`if 条件 { pause(…) }`：一支直接结束、另一支什么都不做。 */
export function exitOf(node: FlowNode): Exit | null {
  if (node.type !== "branch") return null;
  const sides: [FlowNode[], FlowNode[], boolean][] = [
    [node.yes, node.no, false],
    [node.no, node.yes, true],
  ];
  for (const [side, other, negated] of sides) {
    if (other.some(significant)) continue;
    const steps = side.filter(significant);
    const end = steps[steps.length - 1];
    if (!end || !isTerminal(end)) continue;
    if (!steps.slice(0, -1).every((n) => n.type === "file")) continue;
    const file = steps.find((n) => n.type === "file" && n.op === "write");
    return { cond: condOf(node, negated), end, file: file?.type === "file" ? file.name : null };
  }
  return null;
}

export interface Guard {
  conds: Cond[];
  body: FlowNode[];
}

/** 只有一支有步骤的分支。`if a {} else if b { … }` 这种链接着摊平成「a 不成立 且 b」。 */
export function guardOf(node: FlowNode): Guard | null {
  if (node.type !== "branch") return null;
  const yes = node.yes.some(significant);
  const no = node.no.some(significant);
  if (yes === no) return null;
  const negated = !yes;
  const body = negated ? node.no : node.yes;
  const conds = [condOf(node, negated)];
  const only = body.filter(significant);
  if (only.length === 1 && !exitOf(only[0])) {
    const inner = guardOf(only[0]);
    if (inner) return { conds: [...conds, ...inner.conds], body: inner.body };
  }
  return { conds, body };
}

// ---- 一步里的内容 ----

export type Tone = "plain" | "good" | "warn" | "bad";

export type Item =
  | { type: "agents"; node: FlowNode; specs: AgentSpec[]; parallel: boolean }
  /** 不走主线的一行小字：条件 → 去向。写法一样的并成一行，`nodes` 是各自的出处。 */
  | { type: "aside"; when: string; then: string; tone: Tone; nodes: FlowNode[] }
  | { type: "block"; node: FlowNode; icon: "if" | "loop" | "switch" | "try" | "group"; title: string; lanes: { title: string | null; nodes: FlowNode[] }[] }
  | { type: "phase"; node: FlowNode; title: string }
  | { type: "end"; node: FlowNode; status: { text: string; tone: Tone }[]; text: string; file: string | null; tone: Tone }
  /** 只在「判断细节」里出现：日志、读写文件。 */
  | { type: "detail"; node: FlowNode; icon: "log" | "file"; text: string };

export function itemsOf(nodes: FlowNode[]): Item[] {
  const items: Item[] = [];
  let file: string | null = null;
  const aside = (when: string, then: string, tone: Tone, node: FlowNode) => {
    const same = items.find((i) => i.type === "aside" && i.when === when && i.then === then);
    if (same?.type === "aside") same.nodes.push(node);
    else items.push({ type: "aside", when, then, tone, nodes: [node] });
  };
  const visit = (list: FlowNode[]) => {
    list.forEach((node, at) => {
      switch (node.type) {
        case "log":
          items.push({ type: "detail", node, icon: "log", text: node.text });
          return;
        case "file":
          // 紧挨着 complete 写的多半是报告：并进结局那一行。
          if (node.op === "write" && list.slice(at + 1).find(significant)?.type === "finish") file = node.name;
          else items.push({ type: "detail", node, icon: "file", text: `${node.op === "write" ? "写" : "读"} ${node.name}` });
          return;
        case "phase":
          items.push({ type: "phase", node, title: node.title });
          return;
        case "agent":
          items.push({ type: "agents", node, specs: [node.agent], parallel: false });
          return;
        case "parallel":
          items.push({ type: "agents", node, specs: node.agents, parallel: true });
          return;
        case "finish":
        case "gate":
        case "stop": {
          const end = endingOf(node);
          items.push({ type: "end", node, status: node.type === "finish" ? node.status.map(statusWord) : [], text: end.text, file, tone: end.tone });
          file = null;
          return;
        }
        case "branch": {
          const exit = exitOf(node);
          if (exit) {
            const end = endingOf(exit.end);
            // 条件已经说了缺什么，停下时那句多半是同一个意思，不再念一遍。
            if (exit.cond.note && exit.end.type === "gate" && !exit.end.note) end.text = "停下，说明原因";
            aside(whenWords(exit.cond), end.text, end.tone, node);
            return;
          }
          const guard = guardOf(node);
          if (guard) items.push({ type: "block", node, icon: "if", title: whenLabel(guard.conds), lanes: [{ title: null, nodes: guard.body }] });
          else
            items.push({
              type: "block",
              node,
              icon: "if",
              title: node.note ? `看是不是「${node.note}」` : "分两种情况",
              lanes: [
                { title: node.note ?? "一种情况", nodes: node.yes },
                { title: node.note ? "不是" : "另一种情况", nodes: node.no },
              ],
            });
          return;
        }
        case "switch":
          items.push({ type: "block", node, icon: "switch", title: node.note ? `按${node.note}分` : "分几种情况", lanes: node.arms.map((arm) => ({ title: arm.label, nodes: arm.body })) });
          return;
        case "loop":
          items.push({ type: "block", node, icon: "loop", title: loopLabel(node), lanes: [{ title: null, nodes: node.body }] });
          return;
        case "try":
          visit(node.body);
          if (node.catch.some(significant)) items.push({ type: "block", node, icon: "try", title: node.note ? `出错时：${node.note}` : "出错时", lanes: [{ title: null, nodes: node.catch }] });
          else aside("出错时", node.note ?? "跳过，接着往下", "plain", node);
          return;
        case "group":
          items.push({ type: "block", node, icon: "group", title: node.title, lanes: [{ title: null, nodes: node.body }] });
      }
    });
  };
  visit(nodes);
  return items;
}

// ---- 换成人话 ----

const STATUS: Record<string, { text: string; tone: Tone }> = {
  clean: { text: "没问题", tone: "good" },
  issues: { text: "有问题", tone: "warn" },
  verified: { text: "已核实", tone: "good" },
  partial: { text: "部分完成", tone: "plain" },
  failed: { text: "失败", tone: "bad" },
  error: { text: "出错", tone: "bad" },
  ok: { text: "完成", tone: "good" },
  success: { text: "完成", tone: "good" },
  done: { text: "完成", tone: "good" },
  completed: { text: "完成", tone: "good" },
};

/** 脚本 `complete` 的 `status`：认得的翻成中文，别的原样。 */
export function statusWord(status: string): { text: string; tone: Tone } {
  return STATUS[status.trim().toLowerCase()] ?? { text: status, tone: "plain" };
}

/** 一条提前出去的线：什么时候。 */
export function whenWords(cond: Cond): string {
  if (!cond.note) return "特定情况下";
  return cond.negated ? `不是「${cond.note}」` : cond.note;
}

/** 整步（或一块）什么时候才跑：「快速模式时跳过，有可疑问题才做」。 */
export function whenLabel(conds: Cond[]): string {
  const said = conds.flatMap((c) => (c.note ? [c.negated ? `${c.note}时跳过` : `${c.note}才做`] : []));
  return said.length ? said.join("，") : "满足条件才做";
}

export function loopLabel(loop: { hint: string; note: string | null }): string {
  if (loop.note) return `重复：${loop.note}`;
  const times = /^for \S+ in (\d+) ?\.\. ?(\d+)$/.exec(loop.hint);
  if (times) return `重复 ${Number(times[2]) - Number(times[1])} 次`;
  return loop.hint.startsWith("for ") ? "逐个处理" : "重复到满足条件";
}

export function withinLabel(within: Within): string {
  return within.kind === "when" ? whenLabel(within.conds) : loopLabel(within);
}

/** 收尾那一步去了哪。 */
export function endingOf(node: FlowNode): { text: string; tone: Tone } {
  if (node.type === "gate") {
    // 停下时给用户看的那句已经写在脚本里：取第一句。
    const said = node.message.split(/[。！？\n]/)[0].trim();
    return { text: node.note ?? (said && !isTemplated(said) ? `停下：${said}` : "停下，说明原因"), tone: "warn" };
  }
  if (node.type === "stop") {
    const bad = node.how !== "return";
    return { text: node.note ?? (bad ? "报错结束" : "到此结束"), tone: bad ? "bad" : "plain" };
  }
  if (node.type !== "finish") return { text: "", tone: "plain" };
  const only = node.status.length === 1 ? statusWord(node.status[0]) : null;
  const bad = only?.tone === "bad";
  return { text: node.note ?? (bad ? "失败结束" : node.status[0] === "partial" && only ? "到此结束，标为部分完成" : "到此结束"), tone: bad ? "bad" : "plain" };
}

/** `调研员-{i + 1}` → `调研员`：静态图上编号还不知道。全是占位的叫「子代理」。 */
export function whoOf(spec: AgentSpec): string {
  const name = spec.label
    .replace(/[\s\-_:：#/·]*\{[^{}]*\}/g, "")
    .replace(/^[\s\-_:：#/·]+|[\s\-_:：#/·]+$/g, "");
  return name || "子代理";
}

/** 在做什么：写死的 `title`；并行的再加「每个小问题一个，同时跑」。标题运行时才定的不显示占位。 */
export function doingOf(spec: AgentSpec, parallel: boolean): string {
  const parts: string[] = [];
  if (spec.title && !isTemplated(spec.title)) parts.push(spec.title);
  if (spec.over.length) {
    const each = spec.overNotes.filter((n): n is string => !!n);
    parts.push(`${each.length ? each.join(" × ") : "每一项"}一个，同时跑`);
  } else if (parallel) parts.push("同时跑");
  return parts.join(" · ");
}

/** 交回的是什么：schema 的标题 → 有标题的字段 → 字段名。没有 schema 就是一段文字。 */
export function outputOf(spec: AgentSpec): string {
  if (spec.output) return spec.output;
  if (!spec.schema.length) return "一段文字";
  const titled = spec.schema.flatMap((f) => (f.title ? [f.title] : []));
  const names = titled.length ? titled : spec.schema.map((f) => f.name);
  return names.slice(0, 3).join("、") + (names.length > 3 ? "…" : "");
}
