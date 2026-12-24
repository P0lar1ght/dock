// 流程图和插件「作用」只消费 rhai/outline（或 workflow/outline）的 JSON。
// 解析在 Dock 里，用的是 Rhai 自己的语法树，出来的已经是 agent 流程：
// 阶段、子代理、并行、暂停、结束；只整理数据的分支 / 循环 / 辅助函数不在里面。这里不扫脚本文本。
import { useEffect, useState } from "react";
import { dock, RpcError } from "../../dock/client";
import { errorText } from "../../dock/settingsApi";
import { useDockClient, useGatewayId } from "../../dock/store";

export interface PluginParam {
  name: string;
  type: string;
  description: string;
  required: boolean;
  enumValues: string[];
}

export interface PluginTool {
  name: string;
  description: string;
  params: PluginParam[];
  /** execute 里若只返回一个字符串，记在这里。复杂的函数体是 null。 */
  returns: string | null;
  hasView: boolean;
  /** 登记的那份表不是字面量，字段要跑起来才知道。 */
  dynamic: boolean;
}

/** output_schema 的一个字段。 */
export interface SchemaField {
  name: string;
  /** 给人看的名字（JSON Schema 的 `title`）。 */
  title: string | null;
  /** `string` / `integer` / `string[]` / `object[]`… */
  type: string;
  required: boolean;
  description: string;
  /** enum 的取值。 */
  values: string[];
  /** 对象（或对象数组的元素）有哪些字段。 */
  fields: string[];
}

/**
 * 一个子代理：`agent(prompt, #{ … })`，或并行任务表里的一项。
 * label / prompt 是拼出来的文字：运行时才知道的值写成 `{表达式}`（如 `researcher-{i}`）。
 */
export interface AgentSpec {
  label: string;
  /** 在做什么（`title`）；可能带 `{表达式}`。 */
  title: string | null;
  /** 交回的是什么（`output_schema` 顶层的 `title`）。 */
  output: string | null;
  mode: string | null;
  model: string | null;
  effort: string | null;
  phase: string | null;
  /** `agent_type`：预设里的哪个角色。 */
  role: string | null;
  prompt: string;
  schema: SchemaField[];
  /** 并行任务是在哪几层循环里 push 进表的（外层在前，如 `for q in questions`）。 */
  over: string[];
  /** 和 `over` 一一对应：那层循环的 `// @flow` 说明。 */
  overNotes: (string | null)[];
  line: number | null;
}

export type FlowNode = (
  | { type: "phase"; title: string }
  | { type: "agent"; agent: AgentSpec }
  | { type: "parallel"; source: string; agents: AgentSpec[] }
  | { type: "gate"; gate: "pause" | "await"; kind: string; message: string }
  | { type: "finish"; status: string[]; keys: string[]; text: string }
  | { type: "stop"; how: "return" | "throw" | "exit"; text: string }
  | { type: "file"; op: "write" | "read"; name: string }
  | { type: "log"; text: string }
  | { type: "branch"; cond: string; yes: FlowNode[]; no: FlowNode[] }
  | { type: "switch"; subject: string; arms: { label: string; body: FlowNode[] }[] }
  | { type: "loop"; hint: string; body: FlowNode[] }
  | { type: "try"; body: FlowNode[]; catch: FlowNode[] }
  | { type: "group"; title: string; body: FlowNode[] }
) & {
  line: number | null;
  /** 脚本里 `// @flow` 写的说明。 */
  note: string | null;
};

export interface OutlineMeta {
  name: string | null;
  /** 给人看的名字。 */
  title: string | null;
  /** 能直接照抄的用法。 */
  examples: string[];
  description: string | null;
  whenToUse: string | null;
  phases: { title: string; detail: string }[];
}

/** 画流程图要的那部分。 */
export interface FlowOutline {
  meta: OutlineMeta | null;
  nodes: FlowNode[];
}

export interface Outline extends FlowOutline {
  tools: PluginTool[];
  error: string | null;
  loading: boolean;
}

const idle: Outline = { meta: null, nodes: [], tools: [], error: null, loading: false };

/** `script` 为 null 时不请求（预览页用写好的节点，不连 Dock）。 */
export function useOutline(script: string | null): Outline {
  const [state, setState] = useState<Outline>(script === null ? idle : { ...idle, loading: true });
  useEffect(() => {
    if (script === null) {
      setState(idle);
      return;
    }
    let alive = true;
    setState((prev) => ({ ...prev, loading: true, error: null }));
    dock.call<Record<string, unknown>>("rhai/outline", { script }).then(
      (result) => {
        if (!alive) return;
        setState({ ...asOutline(result), tools: asTools(result.tools), error: null, loading: false });
      },
      (e) => {
        if (!alive) return;
        setState({ ...idle, error: outlineError(e) });
      },
    );
    return () => {
      alive = false;
    };
  }, [script]);
  return state;
}

// run 启动后脚本不变：拿到一次就记住，卡片收起再展开、滚出去再回来都不重取。
const runOutlines = new Map<string, FlowOutline>();

/**
 * 一条 run 启动时那份脚本的流程图（`workflow/outline`）。拿不到时 `outline` 为 null。
 * 问会话所在的那台（`GatewayScope`），缓存按主机分开。
 */
export function useRunOutline(threadId: string, runId: string): { outline: FlowOutline | null; error: string | null } {
  const client = useDockClient();
  const key = `${useGatewayId()}\n${threadId}\n${runId}`;
  const [state, setState] = useState<{ key: string; outline: FlowOutline | null; error: string | null }>(() => ({
    key,
    outline: runOutlines.get(key) ?? null,
    error: null,
  }));
  useEffect(() => {
    const cached = runOutlines.get(key);
    if (cached) {
      setState({ key, outline: cached, error: null });
      return;
    }
    let alive = true;
    client.call<Record<string, unknown>>("workflow/outline", { threadId, runId }).then(
      (result) => {
        const outline = asOutline(result);
        runOutlines.set(key, outline);
        if (alive) setState({ key, outline, error: null });
      },
      (e) => {
        if (alive) setState({ key, outline: null, error: outlineError(e) });
      },
    );
    return () => {
      alive = false;
    };
  }, [client, key, threadId, runId]);
  return state.key === key ? state : { outline: null, error: null };
}

function outlineError(e: unknown): string {
  const message = errorText(e);
  if (e instanceof RpcError && message.includes("method not found")) {
    return "这版 Dock 还不会读 Rhai 语法树。重新编译 Dock 后再开一次界面。";
  }
  return message || "读不了这份脚本";
}

export function asOutline(value: unknown): FlowOutline {
  const raw = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  return { meta: asMeta(raw.meta), nodes: asNodes(raw.nodes) };
}

function asMeta(value: unknown): OutlineMeta | null {
  if (!value || typeof value !== "object") return null;
  const raw = value as Record<string, unknown>;
  const phases = Array.isArray(raw.phases)
    ? raw.phases.flatMap((p) => {
        if (!p || typeof p !== "object") return [];
        const row = p as Record<string, unknown>;
        return typeof row.title === "string" ? [{ title: row.title, detail: str(row.detail) }] : [];
      })
    : [];
  return {
    name: strOrNull(raw.name),
    title: strOrNull(raw.title),
    examples: strings(raw.examples),
    description: strOrNull(raw.description),
    whenToUse: strOrNull(raw.whenToUse),
    phases,
  };
}

export function asNodes(value: unknown): FlowNode[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    const node = asNode(item);
    return node ? [node] : [];
  });
}

function asNode(item: unknown): FlowNode | null {
  if (!item || typeof item !== "object") return null;
  const raw = item as Record<string, unknown>;
  const type = typeof raw.type === "string" ? raw.type : "";
  const line = typeof raw.line === "number" ? raw.line : null;
  const note = strOrNull(raw.note);
  const text = (key: string) => str(raw[key]);
  const list = (key: string) => asNodes(raw[key]);
  switch (type) {
    case "phase":
      return { type, line, note, title: text("title") || "阶段" };
    case "agent":
      return { type, line, note, agent: asSpec(raw.agent, line) };
    case "parallel":
      return { type, line, note, source: text("source"), agents: Array.isArray(raw.agents) ? raw.agents.map((a) => asSpec(a, line)) : [] };
    case "gate":
      return { type, line, note, gate: text("gate") === "await" ? "await" : "pause", kind: text("kind"), message: text("message") };
    case "finish":
      return { type, line, note, status: strings(raw.status), keys: strings(raw.keys), text: text("text") };
    case "stop": {
      const how = text("how");
      return { type, line, note, how: how === "throw" || how === "exit" ? how : "return", text: text("text") };
    }
    case "file":
      return { type, line, note, op: text("op") === "read" ? "read" : "write", name: text("name") };
    case "log":
      return { type, line, note, text: text("text") };
    case "branch":
      return { type, line, note, cond: text("cond"), yes: list("yes"), no: list("no") };
    case "switch":
      return {
        type,
        line,
        note,
        subject: text("subject"),
        arms: Array.isArray(raw.arms)
          ? raw.arms.flatMap((arm) => {
              if (!arm || typeof arm !== "object") return [];
              const row = arm as Record<string, unknown>;
              return [{ label: str(row.label), body: asNodes(row.body) }];
            })
          : [],
      };
    case "loop":
      return { type, line, note, hint: text("hint") || "循环", body: list("body") };
    case "try":
      return { type, line, note, body: list("body"), catch: list("catch") };
    case "group":
      return { type, line, note, title: text("title") || "一组", body: list("body") };
    default:
      // 比这版界面新的 Dock 多出来的步骤：留一句旁注，不整个丢掉。
      return { type: "log", line, note: null, text: `未识别的步骤 ${type || "?"}` };
  }
}

function asSpec(value: unknown, line: number | null): AgentSpec {
  const raw = value && typeof value === "object" ? (value as Record<string, unknown>) : {};
  return {
    label: str(raw.label),
    title: strOrNull(raw.title),
    output: strOrNull(raw.output),
    mode: strOrNull(raw.mode),
    model: strOrNull(raw.model),
    effort: strOrNull(raw.effort),
    phase: strOrNull(raw.phase),
    role: strOrNull(raw.role),
    prompt: str(raw.prompt),
    schema: Array.isArray(raw.schema)
      ? raw.schema.flatMap((f) => {
          if (!f || typeof f !== "object") return [];
          const row = f as Record<string, unknown>;
          return [
            {
              name: str(row.name),
              title: strOrNull(row.title),
              type: str(row.type) || "any",
              required: row.required === true,
              description: str(row.description),
              values: strings(row.values),
              fields: strings(row.fields),
            },
          ];
        })
      : [],
    // 早先的 Dock 给的是一个字符串。
    over: typeof raw.over === "string" ? [raw.over] : strings(raw.over),
    overNotes: Array.isArray(raw.overNotes) ? raw.overNotes.map(strOrNull) : [],
    line: typeof raw.line === "number" ? raw.line : line,
  };
}

export function asTools(value: unknown): PluginTool[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    if (!item || typeof item !== "object") return [];
    const raw = item as Record<string, unknown>;
    const params = Array.isArray(raw.params)
      ? raw.params.flatMap((row) => {
          if (!row || typeof row !== "object") return [];
          const param = row as Record<string, unknown>;
          return [
            {
              name: str(param.name),
              type: str(param.type) || "any",
              description: str(param.description),
              required: param.required === true,
              enumValues: strings(param.enumValues),
            },
          ];
        })
      : [];
    return [
      {
        name: str(raw.name),
        description: str(raw.description),
        dynamic: raw.dynamic === true,
        returns: typeof raw.returns === "string" ? raw.returns : null,
        hasView: raw.hasView === true,
        params,
      },
    ];
  });
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

function str(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function strOrNull(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}
