// 流程图的布局语义：按阶段切段、认出侧出口和条件块、把日志挂到连线上、把运行时的子代理对回节点。
// 节点本身来自 Dock（rhai/outline、workflow/outline），这里不碰脚本。
import type { WorkflowAgentRow, WorkflowRun } from "dock-core";
import type { AgentSpec, FlowNode, FlowOutline } from "../plugins/outline";

export interface Section {
  /** `null` 是第一个阶段之前（开始）。 */
  title: string | null;
  detail: string;
  /** 阶段序号：按 meta.phases 的声明，没声明的按出现顺序接在后面。从 1 起。 */
  no: number | null;
  nodes: FlowNode[];
}

export interface FlowModel {
  sections: Section[];
  /** 阶段的先后：声明的在前，脚本里出现但没声明的接在后面。 */
  order: string[];
  phaseNo: (title: string) => number | null;
  /** 每个子代理所在的阶段（`phase:` 选项优先，否则是它前面最近的 `phase()`）。 */
  specPhase: Map<AgentSpec, string | null>;
  /** 文档顺序。运行时按这个顺序对 label。 */
  specs: AgentSpec[];
}

export interface Selection {
  node: FlowNode;
  spec?: AgentSpec;
}

/** 日志不算步骤：只在连线上当旁注。 */
export const significant = (node: FlowNode) => node.type !== "log";

/** 走到这一步 run 就收尾了。Dock 没有 resume：`await_user` 和 `pause` 一样带话收尾。 */
export function isTerminal(node: FlowNode): boolean {
  return node.type === "finish" || node.type === "stop" || node.type === "gate";
}

/** 标题里有运行时的值（`phase(stage)` → `{stage}`）：不进阶段轨、不编号。 */
export const isTemplated = (title: string) => /\{[^{}]*\}/.test(title);

export function buildModel(outline: FlowOutline): FlowModel {
  const declared = outline.meta?.phases ?? [];
  const order = declared.map((p) => p.title);
  const specPhase = new Map<AgentSpec, string | null>();
  const specs: AgentSpec[] = [];
  const visit = (nodes: FlowNode[], inherited: string | null) => {
    let current = inherited;
    for (const node of nodes) {
      if (node.type === "phase") {
        current = node.title;
        if (!order.includes(node.title) && !isTemplated(node.title)) order.push(node.title);
      }
      for (const spec of specsOf(node)) {
        specs.push(spec);
        specPhase.set(spec, spec.phase ?? current);
      }
      for (const child of childrenOf(node)) visit(child, current);
    }
  };
  visit(outline.nodes, null);
  const phaseNo = (title: string) => {
    const at = order.indexOf(title);
    return at < 0 ? null : at + 1;
  };
  const sections: Section[] = [{ title: null, detail: "", no: null, nodes: [] }];
  for (const node of outline.nodes) {
    if (node.type === "phase") {
      const detail = declared.find((p) => p.title === node.title)?.detail ?? "";
      sections.push({ title: node.title, detail, no: phaseNo(node.title), nodes: [] });
    } else {
      sections[sections.length - 1].nodes.push(node);
    }
  }
  return { sections, order, phaseNo, specPhase, specs };
}

function specsOf(node: FlowNode): AgentSpec[] {
  if (node.type === "agent") return [node.agent];
  if (node.type === "parallel") return node.agents;
  return [];
}

export function childrenOf(node: FlowNode): FlowNode[][] {
  switch (node.type) {
    case "branch":
      return [node.yes, node.no];
    case "switch":
      return node.arms.map((arm) => arm.body);
    case "loop":
    case "group":
      return [node.body];
    case "try":
      return [node.body, node.catch];
    default:
      return [];
  }
}

// ---- 分支的几种画法 ----

export interface Exit {
  cond: string;
  /** 走的是「否则」那一支：条件不成立时出去。 */
  negated: boolean;
  /** 出口：complete / pause / return / throw。 */
  end: FlowNode;
  /** 出去前写的 scratch 文件（多半是报告）。 */
  file: string | null;
}

/** `if 条件 { …; complete(…) }`、`if 条件 { pause(…) }`：一支直接结束、另一支什么都不做 → 画成侧出口。 */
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
    return { cond: node.cond, negated, end, file: file?.type === "file" ? file.name : null };
  }
  return null;
}

export interface Guard {
  conds: { text: string; negated: boolean }[];
  body: FlowNode[];
}

/**
 * 只有一支有步骤的分支 → 「仅当 …」块。`if a {} else if b { … }` 这种链接着摊平成
 * 「a 不成立 且 b」，不套两层框。
 */
export function guardOf(node: FlowNode): Guard | null {
  if (node.type !== "branch") return null;
  const yes = node.yes.some(significant);
  const no = node.no.some(significant);
  if (yes === no) return null;
  const negated = !yes;
  const body = negated ? node.no : node.yes;
  const conds = [{ text: node.cond, negated }];
  if (body.length === 1 && !exitOf(body[0])) {
    const inner = guardOf(body[0]);
    if (inner) return { conds: [...conds, ...inner.conds], body: inner.body };
  }
  return { conds, body };
}

// ---- 一列步骤 ----

export interface Note {
  text: string;
  /** `catch` 是 try 失败时那一支（只记了日志）。 */
  kind: "log" | "catch";
}

export interface SpineItem {
  /** 这一步之前的旁注（画在进来的那段连线旁边）。 */
  notes: Note[];
  /** `null`：列尾还剩旁注。 */
  node: FlowNode | null;
  /** 紧挨着 complete 写的 scratch 文件，并进完成那张卡。 */
  file: string | null;
}

/**
 * 把一列节点排成一条主干：日志挂到下一段连线上；catch 里只记日志的 try 摊开（失败那支变成旁注）；
 * complete 前面紧挨着写的文件并进完成卡。
 */
export function spine(nodes: FlowNode[]): SpineItem[] {
  const items: SpineItem[] = [];
  let notes: Note[] = [];
  let file: string | null = null;
  const push = (node: FlowNode) => {
    items.push({ notes, node, file: node.type === "finish" ? file : null });
    notes = [];
    file = null;
  };
  const visit = (list: FlowNode[]) => {
    list.forEach((node, i) => {
      if (node.type === "log") {
        notes.push({ text: node.text, kind: "log" });
      } else if (node.type === "try" && !node.catch.some(significant)) {
        visit(node.body);
        const caught = node.catch.flatMap((n) => (n.type === "log" ? [n.text] : []));
        notes.push({ text: caught.length ? caught.join("；") : "出错就跳过，接着往下", kind: "catch" });
      } else if (node.type === "file" && node.op === "write" && list.slice(i + 1).find(significant)?.type === "finish") {
        file = node.name;
      } else {
        push(node);
      }
    });
  };
  visit(nodes);
  if (notes.length) items.push({ notes, node: null, file: null });
  return items;
}

/** `for q in questions` → `["q", "questions"]`；不是 for 的回 null。 */
export function forParts(hint: string): [string, string] | null {
  const m = /^for (.+?) in (.+)$/s.exec(hint);
  return m ? [m[1], m[2]] : null;
}

// ---- 运行时 ----

export interface RunMatch {
  bySpec: Map<AgentSpec, WorkflowAgentRow[]>;
  /** 对不上任何节点的（label 是运行时才定的、或脚本没给 label）。按阶段归。 */
  stray: WorkflowAgentRow[];
}

/** `researcher-{i}` → `/^researcher-.+?$/`。全是占位（对不上任何东西）的回 null。 */
export function labelPattern(label: string): RegExp | null {
  if (!label) return null;
  const parts = label.split(/\{[^{}]*\}/);
  if (parts.every((p) => p === "")) return null;
  const esc = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`^${parts.map(esc).join(".+?")}$`, "s");
}

/** 运行时的子代理按 label 对回节点；同名的先看阶段，再取文档里靠前的。 */
export function matchRun(model: FlowModel, run: WorkflowRun): RunMatch {
  const slots = model.specs.map((spec) => ({ spec, re: labelPattern(spec.label), phase: model.specPhase.get(spec) ?? null }));
  const bySpec = new Map<AgentSpec, WorkflowAgentRow[]>();
  const stray: WorkflowAgentRow[] = [];
  for (const row of run.agents) {
    const hits = slots.filter((slot) => slot.re?.test(row.label));
    const best = hits.find((slot) => row.phase !== null && slot.phase === row.phase) ?? hits[0];
    if (!best) {
      stray.push(row);
      continue;
    }
    const rows = bySpec.get(best.spec);
    if (rows) rows.push(row);
    else bySpec.set(best.spec, [row]);
  }
  return { bySpec, stray };
}

export type PhaseState = "static" | "done" | "current" | "pending" | "skipped" | "stopped";

/** 一段在这条 run 里走到哪了。开始那段（`title` 为 null）一开跑就算走过。 */
export function phaseState(title: string | null, model: FlowModel, run: WorkflowRun | null): PhaseState {
  if (!run) return "static";
  const running = run.status === "running";
  const current = run.currentPhase ? model.order.indexOf(run.currentPhase) : -1;
  if (title === null) return running && current < 0 ? "current" : "done";
  const at = model.order.indexOf(title);
  if (at < 0) return running ? "pending" : "skipped";
  if (at < current) return "done";
  if (at === current) {
    if (running) return "current";
    return run.status === "completed" ? "done" : "stopped";
  }
  return running ? "pending" : "skipped";
}

/** 一组子代理行合起来的状态：有在跑的算在跑，有失败的算失败。 */
export function rowsStatus(rows: WorkflowAgentRow[]): WorkflowAgentRow["status"] | null {
  if (!rows.length) return null;
  if (rows.some((r) => r.status === "running")) return "running";
  if (rows.some((r) => r.status === "failed")) return "failed";
  if (rows.every((r) => r.status === "cancelled")) return "cancelled";
  return "completed";
}
