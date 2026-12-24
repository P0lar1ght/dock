// 流程图右边的详情：点了子代理看提示词和输出结构，点了别的节点看全文；都能跳到源码那一行。
import type { ReactNode } from "react";
import { Bot, Code2, X } from "lucide-react";
import type { AgentSpec, FlowNode } from "../plugins/outline";
import { exitOf, type Selection } from "./model";
import { Tpl } from "./FlowGraph";

const MODE: Record<string, string> = {
  "read-only": "只读：不能写文件、不能跑会改东西的命令",
  "read-write": "可读写文件",
  execute: "可读写、可跑命令",
  all: "全部工具",
};

export function FlowInspector({
  selection,
  onClose,
  onSource,
}: {
  selection: Selection;
  onClose: () => void;
  /** 跳到源码第几行。 */
  onSource: ((line: number) => void) | null;
}) {
  const { node, spec } = selection;
  const line = spec?.line ?? node.line;
  return (
    <aside className="enter-fade flex w-[360px] shrink-0 flex-col border-l border-line">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-4 py-2.5">
        <span className="min-w-0 flex-1 truncate text-[12.5px] font-semibold text-ink">{spec ? "子代理" : titleOf(node)}</span>
        <button
          type="button"
          aria-label="关闭详情"
          onClick={onClose}
          className="motion-colors flex size-6 items-center justify-center rounded-md text-ink-4 hover:bg-hover hover:text-ink-2"
        >
          <X size={14} />
        </button>
      </div>
      <div className="thin-scroll min-h-0 flex-1 overflow-y-auto px-4 py-3">{spec ? <SpecDetail spec={spec} node={node} /> : <NodeDetail node={node} />}</div>
      {line !== null && onSource && (
        <div className="shrink-0 border-t border-line px-4 py-2">
          <button type="button" onClick={() => onSource(line)} className="flex items-center gap-1.5 text-[12px] font-medium text-accent hover:underline">
            <Code2 size={13} />
            在源码第 {line} 行看
          </button>
        </div>
      )}
    </aside>
  );
}

function SpecDetail({ spec, node }: { spec: AgentSpec; node: FlowNode }) {
  return (
    <div className="flex flex-col gap-4">
      <div className="flex items-start gap-2">
        <span className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-[#eef5ff] text-accent">
          <Bot size={15} />
        </span>
        <span className="min-w-0 flex-1 break-all pt-1 font-mono text-[13px] font-semibold text-ink">{spec.label ? <Tpl text={spec.label} /> : "（没写 label）"}</span>
      </div>
      <Rows>
        {node.type === "parallel" && (
          <Row k="怎么跑">
            和同一批的一起并行
            {spec.over.map((hint, i) => (
              <span key={i} className="block">
                {spec.overNotes[i] && `${spec.overNotes[i]}一个 · `}
                <Mono>{hint}</Mono>
              </span>
            ))}
          </Row>
        )}
        {spec.title && (
          <Row k="在做什么">
            <Tpl text={spec.title} />
          </Row>
        )}
        <Row k="权限">{spec.mode ? (MODE[spec.mode] ?? spec.mode) : "没限定（按预设）"}</Row>
        {spec.role && <Row k="角色">{spec.role}</Row>}
        {spec.model && <Row k="模型">{spec.model}</Row>}
        {spec.effort && <Row k="推理">{spec.effort}</Row>}
        {spec.phase && <Row k="记在阶段">{spec.phase}</Row>}
      </Rows>
      <Block title="提示词" hint="{…} 是跑的时候才填进去的值">
        {spec.prompt ? (
          <p className="whitespace-pre-wrap break-words rounded-lg bg-[#f7f7f9] px-3 py-2.5 text-[12px] leading-relaxed text-ink-2">
            <Tpl text={spec.prompt} />
          </p>
        ) : (
          <p className="text-[12px] text-ink-4">提示词是运行时才拼出来的。</p>
        )}
      </Block>
      <Block title="交回什么" hint={spec.output ?? (spec.schema.length ? "output_schema" : undefined)}>
        {spec.schema.length === 0 ? (
          <p className="text-[12px] text-ink-4">一段文本（没有 output_schema）。</p>
        ) : (
          <div className="flex flex-col divide-y divide-[#f0f0f2] rounded-lg border border-[#ececf0]">
            {spec.schema.map((field) => (
              <div key={field.name} className="flex flex-col gap-0.5 px-3 py-2">
                <span className="flex flex-wrap items-center gap-1.5">
                  <span className="font-mono text-[12px] font-semibold text-ink">{field.name}</span>
                  {field.title && <span className="text-[12px] text-ink-2">{field.title}</span>}
                  <span className="rounded bg-[#f2f2f7] px-1 font-mono text-[10.5px] text-ink-3">{field.type}</span>
                  {field.required && <span className="text-[10.5px] text-[#b25e00]">必填</span>}
                </span>
                {field.description && <span className="text-[11.5px] text-ink-3">{field.description}</span>}
                {field.values.length > 0 && <span className="font-mono text-[11px] text-ink-4">{field.values.join(" | ")}</span>}
                {field.fields.length > 0 && <span className="break-words font-mono text-[11px] text-ink-4">{field.fields.join(", ")}</span>}
              </div>
            ))}
          </div>
        )}
      </Block>
    </div>
  );
}

function NodeDetail({ node }: { node: FlowNode }) {
  switch (node.type) {
    case "branch": {
      const exit = exitOf(node);
      return (
        <Rows>
          {node.note && <Row k="说明">{node.note}</Row>}
          <Row k="条件">
            <Mono>{node.cond}</Mono>
          </Row>
          {exit && (
            <>
              <Row k="何时出去">{exit.cond.negated ? "条件不成立时" : "条件成立时"}</Row>
              {exit.file && <Row k="先写">{exit.file}</Row>}
              <Row k="然后">
                <NodeSummary node={exit.end} />
              </Row>
            </>
          )}
        </Rows>
      );
    }
    case "gate":
      return (
        <Rows>
          <Row k="类型">
            run 以 {node.kind || "?"}_paused 收尾，下面这句话给用户看。Dock 没有 resume，用户要带新参数重跑。
          </Row>
          {node.kind && <Row k="kind">{node.kind}</Row>}
          {node.message && <Row k="给用户看">{node.message}</Row>}
        </Rows>
      );
    default:
      return (
        <Rows>
          <Row k="内容">
            <NodeSummary node={node} />
          </Row>
        </Rows>
      );
  }
}

function NodeSummary({ node }: { node: FlowNode }) {
  switch (node.type) {
    case "finish":
      return (
        <>
          complete(){node.status.length > 0 && <>，status 可能是 <Mono>{node.status.join(" / ")}</Mono></>}
          {node.keys.length > 0 && <>，交回 <Mono>{node.keys.join(", ")}</Mono></>}
          {node.text && <Mono>{node.text}</Mono>}
        </>
      );
    case "gate":
      return (
        <>
          {node.gate === "await" ? "交给用户" : "暂停"}，run 收尾：{node.message || node.kind}
        </>
      );
    case "stop":
      return (
        <>
          {node.how === "throw" ? "抛出错误" : node.how === "exit" ? "exit()（Dock 里不可用，run 会失败）" : "return"} {node.text && <Mono>{node.text}</Mono>}
        </>
      );
    case "try":
      return <>前面那一步出错时：{node.note ?? "记一条日志，接着往下"}</>;
    case "loop":
      return <Mono>{node.hint}</Mono>;
    case "switch":
      return <Mono>switch {node.subject}</Mono>;
    case "group":
      return <>{node.title}</>;
    default:
      return <>{node.type}</>;
  }
}

function titleOf(node: FlowNode): string {
  switch (node.type) {
    case "branch":
      return exitOf(node) ? "提前出去" : "条件";
    case "gate":
      return node.gate === "await" ? "等用户回复" : "暂停";
    case "finish":
      return "完成";
    case "stop":
      return "结束";
    case "try":
      return "出错时";
    default:
      return "步骤";
  }
}

function Rows({ children }: { children: ReactNode }) {
  return <dl className="grid grid-cols-[72px_minmax(0,1fr)] gap-x-3 gap-y-1.5 text-[12px]">{children}</dl>;
}

function Row({ k, children }: { k: string; children: ReactNode }) {
  return (
    <>
      <dt className="text-ink-4">{k}</dt>
      <dd className="min-w-0 break-words text-ink-2">{children}</dd>
    </>
  );
}

function Block({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-1.5">
      <span className="flex items-baseline gap-2">
        <span className="text-[12px] font-semibold text-ink">{title}</span>
        {hint && <span className="text-[11px] text-ink-4">{hint}</span>}
      </span>
      {children}
    </section>
  );
}

function Mono({ children }: { children: ReactNode }) {
  return <span className="break-all font-mono text-[11.5px] text-ink-2">{children}</span>;
}
