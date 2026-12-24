// 工作流的流程图：一条竖线，一步一段，写清谁来做、交出什么。
// 回答的是「它会做什么」，不是某一次跑到哪了（那是对话里的运行卡，features/workflows）。
// 判断条件的原文、日志、读写文件平时不画，`detail` 打开才有。排版语义在 model.ts。
import { Fragment, useMemo, type ReactNode } from "react";
import { Bot, CornerDownRight, FileText, GitBranch, Repeat, ScrollText, ShieldAlert, Split, SquareDashed } from "lucide-react";
import type { AgentSpec, FlowNode, FlowOutline } from "../plugins/outline";
import { doingOf, itemsOf, outputOf, sectionsOf, whoOf, withinLabel, type Item, type Section, type Selection, type Tone } from "./model";

export type { Selection } from "./model";

export interface FlowGraphProps {
  outline: FlowOutline;
  /** 连判断条件的原文、日志、读写的文件一起画。 */
  detail?: boolean;
  selected?: Selection | null;
  onSelect?: (selection: Selection) => void;
  /** 跳到源码第几行。没有就只写行号。 */
  onSource?: (line: number) => void;
}

type View = Omit<FlowGraphProps, "outline">;

export function FlowGraph({ outline, ...view }: FlowGraphProps) {
  const sections = useMemo(() => sectionsOf(outline), [outline]);
  return (
    // 左边留一条窄道：可能跳过的那一步，旁路从这里绕过去。
    <ol className="flex min-w-0 flex-col pl-3.5">
      {sections.map((section, i) => (
        <SectionView key={i} section={section} last={i === sections.length - 1} view={view} />
      ))}
    </ol>
  );
}

// ---- 一步 ----

function SectionView({ section, last, view }: { section: Section; last: boolean; view: View }) {
  const skippable = section.within.some((w) => w.kind === "when");
  const rail = (
    <div className="flex flex-col items-center">
      {section.title === null ? (
        <>
          <span aria-hidden className="h-2 w-[1.5px] shrink-0 bg-[#e0e0e5]" />
          <span className="z-[1] size-2.5 shrink-0 rounded-full border-[1.5px] border-[#c7c7cc] bg-white" />
        </>
      ) : (
        <span
          className={`z-[1] flex size-[26px] shrink-0 items-center justify-center rounded-full border-[1.5px] border-[#c7c7cc] bg-white text-[12px] font-semibold ${
            skippable ? "border-dashed text-ink-4" : "text-ink-2"
          }`}
        >
          {section.no ?? "·"}
        </span>
      )}
      {!last && <span aria-hidden className="w-[1.5px] flex-1 bg-[#e0e0e5]" />}
    </div>
  );
  return (
    <li className="relative grid grid-cols-[26px_minmax(0,1fr)] gap-x-4">
      {skippable && !last && (
        <span aria-hidden className="absolute -bottom-[13px] -left-[13px] -top-[22px] w-[25px] rounded-l-[14px] border-[1.5px] border-r-0 border-dashed border-[#c7c7cc]" />
      )}
      {rail}
      <div className={`min-w-0 pt-0.5 ${last ? "" : "pb-6"}`}>
        {(section.title !== null || section.within.length > 0) && (
          <div className="flex flex-wrap items-baseline gap-x-2.5 gap-y-0.5">
            {section.title !== null && (
              <span className="text-[14px] font-semibold text-ink">
                <Tpl text={section.title} />
              </span>
            )}
            {section.within.map((w, i) => (
              <span key={i} className="flex items-center gap-1 text-[12px] text-ink-4">
                {w.kind === "loop" && <Repeat size={11} className="shrink-0" />}
                {withinLabel(w)}
              </span>
            ))}
          </div>
        )}
        {section.detail && <p className="mt-px text-[13px] leading-relaxed text-ink-3">{section.detail}</p>}
        {view.detail &&
          section.within.map((w, i) => (
            <Raw key={i} line={w.node.line} onSource={view.onSource}>
              {w.kind === "loop" ? w.hint : w.conds.map((c) => (c.negated ? `!(${c.text})` : c.text)).join(" && ")}
            </Raw>
          ))}
        <Items nodes={section.nodes} view={view} />
      </div>
    </li>
  );
}

// ---- 一步里的内容 ----

function Items({ nodes, view }: { nodes: FlowNode[]; view: View }) {
  const items = useMemo(() => itemsOf(nodes), [nodes]);
  return (
    <div className="flex flex-col">
      {items.map((item, i) => (item.type === "detail" && !view.detail ? null : <ItemView key={i} item={item} view={view} />))}
    </div>
  );
}

function ItemView({ item, view }: { item: Item; view: View }) {
  switch (item.type) {
    case "agents":
      return <Agents item={item} view={view} />;
    case "aside":
      return (
        <div className="mt-1.5">
          <button
            type="button"
            disabled={!view.onSelect}
            onClick={() => view.onSelect?.({ node: item.nodes[0] })}
            className="flex max-w-full items-baseline gap-1.5 rounded text-left text-[12px] text-ink-4 enabled:hover:text-ink-3"
          >
            <CornerDownRight size={12} className="shrink-0 translate-y-0.5 text-ink-5" />
            <span className="min-w-0">
              {item.when} <span className={TONE[item.tone]}>→ {item.then}</span>
            </span>
          </button>
          {view.detail &&
            item.nodes.map((node, i) =>
              node.type === "branch" ? (
                <Raw key={i} line={node.line} onSource={view.onSource} indent>
                  {node.cond}
                </Raw>
              ) : null,
            )}
        </div>
      );
    case "block":
      return <Block item={item} view={view} />;
    case "phase":
      return (
        <p className="mt-2.5 text-[13px] font-semibold text-ink">
          <Tpl text={item.title} />
        </p>
      );
    case "end":
      return (
        <div className="mt-2.5 flex flex-wrap items-center gap-1.5 text-[12px] text-ink-3">
          {item.status.length > 0 ? (
            <>
              <span>结果会是</span>
              {item.status.map((s) => (
                <span key={s.text} className={`rounded-full px-2 py-px ${PILL[s.tone]}`}>
                  {s.text}
                </span>
              ))}
            </>
          ) : (
            <span className={TONE[item.tone]}>{item.text}</span>
          )}
          {item.file && (
            <span className="ml-1 flex items-center gap-1 text-ink-4">
              <FileText size={11} />
              写进 <span className="font-mono text-[11.5px]">{item.file}</span>
            </span>
          )}
        </div>
      );
    case "detail":
      return (
        <p className="mt-1.5 flex items-start gap-1.5 text-[11.5px] leading-relaxed text-ink-4">
          {item.icon === "log" ? <ScrollText size={11} className="mt-1 shrink-0 text-ink-5" /> : <FileText size={11} className="mt-1 shrink-0 text-ink-5" />}
          <span className="min-w-0 break-words">
            <Tpl text={item.text} />
          </span>
        </p>
      );
  }
}

const TONE: Record<Tone, string> = { plain: "text-ink-3", good: "text-[#1d7a35]", warn: "text-[#b25e00]", bad: "text-[#c0392b]" };
const PILL: Record<Tone, string> = {
  plain: "bg-[#f0f0f2] text-ink-2",
  good: "bg-[#effaf1] text-[#1d7a35]",
  warn: "bg-[#fff7e6] text-[#b25e00]",
  bad: "bg-[#fff1f0] text-[#c0392b]",
};

// ---- 子代理 ----

const MODE: Record<string, string> = { "read-only": "只读", "read-write": "可写文件", execute: "可跑命令", all: "全部工具" };

function Agents({ item, view }: { item: Extract<Item, { type: "agents" }>; view: View }) {
  if (!item.specs.length) return <p className="mt-2.5 rounded-xl border border-dashed border-[#d1d1d6] px-3 py-2 text-[12.5px] text-ink-4">同时跑一批子代理，跑的时候才知道是哪些</p>;
  return (
    <div className="mt-2.5 flex flex-col gap-1.5">
      {item.specs.map((spec, i) => (
        <AgentCard key={i} node={item.node} spec={spec} parallel={item.parallel} view={view} />
      ))}
    </div>
  );
}

function AgentCard({ node, spec, parallel, view }: { node: FlowNode; spec: AgentSpec; parallel: boolean; view: View }) {
  const many = parallel && spec.over.length > 0;
  const doing = [doingOf(spec, parallel), spec.mode ? (MODE[spec.mode] ?? spec.mode) : ""].filter(Boolean).join(" · ");
  const isSelected = view.selected?.spec === spec;
  const card = (
    <button
      type="button"
      disabled={!view.onSelect}
      onClick={() => view.onSelect?.({ node, spec })}
      title={view.onSelect ? "看提示词和要交回的字段" : undefined}
      className={`motion-colors relative z-[1] flex w-full min-w-0 flex-wrap items-center gap-x-2.5 gap-y-0.5 rounded-[11px] border bg-white px-3 py-2 text-left enabled:hover:bg-[#f7f9ff] ${
        isSelected ? "border-accent" : "border-[#e5e5ea]"
      }`}
    >
      <span className="flex size-[26px] shrink-0 items-center justify-center rounded-lg bg-[#eef5ff] text-accent">
        <Bot size={14} />
      </span>
      <span className="shrink-0 text-[13px] font-medium text-ink">
        {whoOf(spec)}
        {many && " ×N"}
      </span>
      <span className="min-w-0 flex-1 basis-40 text-[12px] leading-snug text-ink-4">{doing}</span>
      <span className="text-[12px] text-ink-3">
        <span className="mr-1 text-ink-4">交出</span>
        {outputOf(spec)}
      </span>
    </button>
  );
  if (!many) return card;
  // 一叠：同一份提示词派好几个，几个要跑起来才知道。
  return (
    <div className="relative mb-2">
      {card}
      <span aria-hidden className="absolute inset-x-1.5 -bottom-1 h-3 rounded-b-[10px] border border-t-0 border-[#e5e5ea] bg-white" />
      <span aria-hidden className="absolute inset-x-3 -bottom-2 -z-[1] h-3 rounded-b-[10px] border border-t-0 border-[#ececf0] bg-white" />
    </div>
  );
}

// ---- 块：没提到主线上的条件、循环、分情况 ----

const BLOCK_ICON = { if: GitBranch, loop: Repeat, switch: Split, try: ShieldAlert, group: SquareDashed };

function Block({ item, view }: { item: Extract<Item, { type: "block" }>; view: View }) {
  const Icon = BLOCK_ICON[item.icon];
  const { node } = item;
  const raw = node.type === "branch" ? node.cond : node.type === "switch" ? `switch ${node.subject}` : node.type === "loop" ? node.hint : null;
  return (
    <div className="isolate mt-2.5 border-l-[1.5px] border-[#e0e0e5] pl-3.5">
      <p className="flex items-center gap-1.5 text-[12px] text-ink-3">
        <Icon size={12} className="shrink-0 text-ink-4" />
        {item.title}
      </p>
      {view.detail && raw && (
        <Raw line={node.line} onSource={view.onSource}>
          {raw}
        </Raw>
      )}
      {item.lanes.map((lane, i) =>
        lane.title === null ? (
          <Items key={i} nodes={lane.nodes} view={view} />
        ) : (
          <div key={i} className="mt-2">
            <p className="text-[12px] font-medium text-ink-2">{lane.title}</p>
            {lane.nodes.length ? <Items nodes={lane.nodes} view={view} /> : <p className="text-[12px] text-ink-4">不做什么，接着往下</p>}
          </div>
        ),
      )}
    </div>
  );
}

// ---- 小件 ----

/** 脚本里的原文 + 行号。 */
function Raw({ children, line, onSource, indent = false }: { children: ReactNode; line: number | null; onSource?: (line: number) => void; indent?: boolean }) {
  return (
    <p className={`enter-fade mt-1 break-words rounded-[7px] bg-[#f7f7f9] px-2.5 py-1 font-mono text-[11px] leading-relaxed text-ink-3 ${indent ? "ml-[18px]" : ""}`}>
      {children}
      {line !== null &&
        (onSource ? (
          <button type="button" onClick={() => onSource(line)} className="ml-2 font-sans text-accent hover:underline">
            第 {line} 行
          </button>
        ) : (
          <span className="ml-2 font-sans text-ink-4">第 {line} 行</span>
        ))}
    </p>
  );
}

/** 拼出来的文字：`{表达式}` 是运行时才知道的值，标成占位。 */
export function Tpl({ text }: { text: string }) {
  const parts = text.split(/(\{[^{}]*\})/);
  return (
    <>
      {parts.map((part, i) =>
        i % 2 === 1 ? (
          <span key={i} className="rounded bg-[#0a84ff14] px-[3px] font-mono text-[0.92em] text-accent">
            {part.slice(1, -1)}
          </span>
        ) : (
          <Fragment key={i}>{part}</Fragment>
        ),
      )}
    </>
  );
}
