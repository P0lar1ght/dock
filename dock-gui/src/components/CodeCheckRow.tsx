// 改完代码，语言服务器新报的错误：收成一行「多出 N 个错误 · 哪几个文件」，点开逐条看，
// 点一条在文件面板里打开。没有单独的设计稿，行的样子跟 SystemReminderRow 一致。

import { useState } from "react";
import { ChevronDown, FileWarning } from "lucide-react";
import type { CodeCheck } from "../dock/codeCheck";
import { store } from "../dock/store";

const base = (path: string) => path.split("/").pop() || path;

export function CodeCheckRow({ check, threadId }: { check: CodeCheck; threadId: string }) {
  const [open, setOpen] = useState(false);
  const { total, closing, problems } = check;
  const files = [...new Set(problems.map((p) => base(p.path)))];
  const hidden = total - problems.length;
  return (
    <div className="enter-fade flex min-w-0 shrink-0 flex-col">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="motion-colors flex min-w-0 items-center gap-1.5 text-left text-[12px] text-ink-4 hover:text-ink-2"
      >
        <FileWarning size={12} className="shrink-0 text-[#b25e00]" />
        <span className="shrink-0">
          {closing ? "收尾前又多出" : "改完多出"} <span className="tabular-nums text-ink-2">{total}</span> 个错误
        </span>
        <span className="min-w-0 flex-1 truncate">{files.join("、")}</span>
        <ChevronDown
          size={12}
          className="shrink-0 transition-transform duration-[var(--dur-base)]"
          style={{ transform: open ? "rotate(180deg)" : undefined }}
        />
      </button>
      <div className="fold" data-open={open}>
        <div>
          <div className="mt-1.5 flex flex-col rounded-[10px] border border-[#e5e5ea] bg-[#f5f5f7] px-1.5 py-1.5 text-[12px] leading-relaxed">
            {problems.map((p, i) => (
              <button
                key={i}
                type="button"
                disabled={!threadId}
                title={`${p.path}:${p.line}`}
                onClick={() => threadId && store.openFile(threadId, { path: p.path, line: p.line })}
                className="motion-colors flex min-w-0 items-baseline gap-2 rounded-md px-1.5 py-0.5 text-left enabled:hover:bg-[#ebebef]"
              >
                <span className="max-w-[40%] shrink-0 truncate font-mono text-[11.5px] text-ink-3">
                  {base(p.path)}:{p.line}
                </span>
                <span className="min-w-0 flex-1 break-words text-ink-2">{p.message}</span>
              </button>
            ))}
            {hidden > 0 && <span className="px-1.5 py-0.5 text-ink-4">另有 {hidden} 个没列出来</span>}
          </div>
        </div>
      </div>
    </div>
  );
}
