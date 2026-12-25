// 主代理和子代理之间的对话，画成「@对方 正文」的消息。
// 视觉沿用子代理面板的气泡（SubagentPanel 的 Bubble / ReportCard）：同一圆角、边框、
// 蓝 / 灰两种色调，enter-up 入场。没有单独的 Wonder 设计稿。
//
// - AgentBubble：一条消息。主代理发出的（send_message）是蓝色；子代理发来的是灰色。
// - AgentTurnEnd：子代理跑完一轮（没有发话时带着它那一轮的正文，可展开）。
// - SystemReminderRow：harness 注入、模型看得见的一块，收成一行，点开看全文。

import { useState } from "react";
import { Bot, ChevronDown, CircleCheck, CircleSlash, Info } from "lucide-react";
import { subagentHandle, type SubagentsState } from "dock-core";
import { Markdown } from "./Markdown";
import { formatSeconds } from "./ToolCard";

/** 对话里叫主代理的名字。 */
export const MAIN_HANDLE = "主代理";

/** 对话里叫这个子代理的名字（`explore-1`）。 */
export function handleOf(subagents: SubagentsState, agentId: string): string {
  return subagentHandle(subagents, agentId);
}

export function AgentBubble({
  from,
  to,
  text,
  outgoing,
  onOpen,
  failed,
}: {
  /** 说话的一方（`主代理` / `explore-1`）。 */
  from: string;
  /** 收件的一方，画成正文前面的 @。 */
  to: string;
  text: string;
  /** 主代理发出的：蓝色。 */
  outgoing: boolean;
  /** 点发件人 / 收件人里的子代理：在右侧面板打开它。 */
  onOpen?: () => void;
  /** 没送到（`send_message` 报错）：这一行写原因。 */
  failed?: string;
}) {
  const box = outgoing ? "border-[#0a84ff1a] bg-[#0a84ff14]" : "border-[#e5e5ea] bg-white";
  const name = (
    <span className={`text-[11px] font-medium ${outgoing ? "text-accent" : "text-[#8e8e93]"}`}>{from}</span>
  );
  return (
    <div className={`enter-up flex min-w-0 shrink-0 flex-col gap-1 rounded-[10px] border px-3 py-2 ${box}`}>
      {/* 头一行写谁对谁说：子代理那一头可点，在右侧面板打开它。 */}
      <span className="flex min-w-0 items-center gap-1.5 text-[11px] text-[#8e8e93]">
        {!outgoing && <Bot size={12} className="shrink-0" />}
        {onOpen && !outgoing ? (
          <button type="button" onClick={onOpen} className="motion-colors hover:underline">
            {name}
          </button>
        ) : (
          name
        )}
        <span aria-hidden>→</span>
        {onOpen && outgoing ? (
          <button type="button" onClick={onOpen} className="motion-colors font-medium hover:underline">
            {to}
          </button>
        ) : (
          <span className="font-medium">{to}</span>
        )}
      </span>
      {/* 回报常是 markdown（清单、代码路径）：@ 拼进第一段，和正文排在同一行。 */}
      <div className="min-w-0 text-[13px] leading-[1.55] text-ink">
        <Markdown text={withMention(to, text)} />
      </div>
      {failed && <span className="text-[11px] text-[#c0392b]">没送到：{failed}</span>}
    </div>
  );
}

export function AgentTurnEnd({
  from,
  interrupted,
  durationMs,
  text,
  onOpen,
}: {
  from: string;
  interrupted: boolean;
  durationMs: number | null;
  /** 这一轮的正文；已经发过话的为空。 */
  text: string;
  onOpen?: () => void;
}) {
  const [open, setOpen] = useState(false);
  const Icon = interrupted ? CircleSlash : CircleCheck;
  const what = interrupted ? "被打断了" : "跑完了这一轮";
  const head = (
    <>
      <Icon size={12} className="shrink-0" />
      <span className="min-w-0 truncate">
        {onOpen ? (
          <span
            role="link"
            tabIndex={0}
            onClick={(e) => {
              e.stopPropagation();
              onOpen();
            }}
            onKeyDown={(e) => e.key === "Enter" && onOpen()}
            className="font-medium text-ink-3 hover:underline"
          >
            {from}
          </span>
        ) : (
          <span className="font-medium text-ink-3">{from}</span>
        )}{" "}
        {what}
        {durationMs !== null && <span className="tabular-nums"> · {formatSeconds(durationMs)}</span>}
      </span>
    </>
  );
  if (!text) {
    return <div className="enter-fade flex min-w-0 shrink-0 items-center gap-1.5 text-[12px] text-ink-4">{head}</div>;
  }
  return (
    <div className="enter-fade flex min-w-0 shrink-0 flex-col">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="motion-colors flex min-w-0 items-center gap-1.5 text-left text-[12px] text-ink-4 hover:text-ink-2"
      >
        {head}
        <ChevronDown
          size={12}
          className="shrink-0 transition-transform duration-[var(--dur-base)]"
          style={{ transform: open ? "rotate(180deg)" : undefined }}
        />
      </button>
      <div className="fold" data-open={open}>
        <div>
          <div className="mt-1.5 rounded-[10px] border border-[#e5e5ea] bg-[#f5f5f7] px-3 py-2 text-[13px]">
            <Markdown text={withMention(MAIN_HANDLE, text)} />
          </div>
        </div>
      </div>
    </div>
  );
}

/** 发给模型的提醒，折成一行。连着来的几条可以一起给：并成一行，点开逐条看。 */
export function SystemReminderRow({ items }: { items: { id: string; text: string; truncated: boolean; chars: number }[] }) {
  const [open, setOpen] = useState(false);
  const bodies = items.map((i) => ({ ...i, body: unwrap(i.text) }));
  const summary =
    items.length > 1
      ? `${items.length} 条`
      : bodies[0]?.body
          .split("\n")
          .map(plainLine)
          .find(Boolean);
  return (
    <div className="enter-fade flex min-w-0 shrink-0 flex-col">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="motion-colors flex min-w-0 items-center gap-1.5 text-left text-[12px] text-ink-4 hover:text-ink-2"
      >
        <Info size={12} className="shrink-0" />
        <span className="shrink-0">系统提示</span>
        <span
          className={`min-w-0 flex-1 truncate transition-opacity duration-[var(--dur-base)] ${open ? "opacity-0" : "opacity-100"}`}
        >
          {summary}
        </span>
        <ChevronDown
          size={12}
          className="shrink-0 transition-transform duration-[var(--dur-base)]"
          style={{ transform: open ? "rotate(180deg)" : undefined }}
        />
      </button>
      <div className="fold" data-open={open}>
        <div>
          {bodies.map(({ id, body, truncated, chars }) => (
            <div
              key={id}
              className="mt-1.5 whitespace-pre-wrap break-words rounded-[10px] border border-[#e5e5ea] bg-[#f5f5f7] px-3 py-2 font-mono text-[11.5px] leading-relaxed text-ink-3"
            >
              {body}
              {truncated && <div className="mt-1 text-ink-4">（只显示了前一段，原文 {chars} 字）</div>}
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

/**
 * 「**@对方** 正文」。正文以块级 markdown 开头（列表、标题、引用、代码块、表格）时
 * @ 单独一段，免得把那一块拆坏。
 */
export function withMention(to: string, text: string): string {
  const mention = `**@${to}**`;
  const body = text.trim();
  if (!body) return mention;
  const block = /^(?:[-*+]\s|\d+[.)]\s|#{1,6}\s|>|```|~~~|\|)/.test(body);
  return block ? `${mention}\n\n${body}` : `${mention} ${body}`;
}

/** 折起来那一行的摘要：去掉标题记号、反引号和尖括号标签（整行只有标签的跳过）。 */
function plainLine(line: string): string {
  return line
    .replace(/^#+\s*/, "")
    .replace(/<\/?[a-z_-]+>/gi, "")
    .replace(/`/g, "")
    .trim();
}

/** 去掉外面那层 `<system-reminder>` 标签。 */
function unwrap(text: string): string {
  return text
    .replace(/^\s*<system-reminder>\s*/, "")
    .replace(/\s*<\/system-reminder>\s*$/, "")
    .trim();
}
