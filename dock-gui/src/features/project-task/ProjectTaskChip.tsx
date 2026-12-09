// `project_task` 派出去的那个项目会话：项目名、会话标题、它现在在干嘛，点「打开」切过去。
// 样子照对话流里的画布卡（CanvasChip，34px 基底）。状态要订阅那个会话才跟得上：开着就 watch。

import { useEffect } from "react";
import { CircleCheck, FolderGit2, Hand, type LucideIcon } from "lucide-react";
import { useApp, useThreadSelector, useDockStore } from "../../dock/store";

type Tone = "blue" | "amber" | "green" | "gray";

const TONE: Record<Tone, { box: string; icon: string; link: string }> = {
  blue: { box: "border-[#0a84ff]/35 bg-white", icon: "text-accent", link: "text-accent" },
  amber: { box: "border-[#f5a623]/45 bg-[#fffaf0]", icon: "text-[#b26a00]", link: "text-[#b26a00]" },
  green: { box: "border-[#34c759]/35 bg-white", icon: "text-[#1a7f37]", link: "text-accent" },
  gray: { box: "border-line-strong bg-white", icon: "text-ink-4", link: "text-ink-3" },
};

/** 工具回的原文里那两行（Rust `project_task` 的返回格式）。 */
export function parseResult(output: string): { threadId: string; project: string } | null {
  const threadId = output.match(/^thread_id: (\S+)$/m)?.[1];
  const project = output.match(/^project: (.+)$/m)?.[1];
  return threadId && project ? { threadId, project } : null;
}

export function ProjectTaskChip({ threadId, project, fallbackTitle }: { threadId: string; project: string; fallbackTitle: string }) {
  const store = useDockStore();
  const app = useApp();
  const session = app.sessions.find((s) => s.id === threadId);
  const open = !!session?.open;
  const turns = useThreadSelector(threadId, (t) => t.turns.length);
  useEffect(() => {
    if (open) store.watch(threadId);
  }, [open, threadId]);

  const name = project.split("/").filter(Boolean).pop() ?? project;
  const title = session && session.title !== "新对话" ? session.title : fallbackTitle;
  const running = app.running.has(threadId);
  const waiting = app.waiting.has(threadId);

  let tone: Tone = "gray";
  let icon: LucideIcon = FolderGit2;
  let state = "";
  let pulse = false;
  if (waiting) {
    tone = "amber";
    icon = Hand;
    state = "等你批准";
  } else if (running) {
    tone = "blue";
    pulse = true;
    state = "在跑";
  } else if (turns > 0) {
    tone = "green";
    icon = CircleCheck;
    state = "这一轮跑完了";
  } else if (session && !open) {
    state = "已关闭";
  }
  const text = [name, title].filter(Boolean).join(" · ");
  const t = TONE[tone];
  const Icon = icon;
  return (
    <div className={`enter-up mt-1 flex h-[34px] max-w-[560px] items-center gap-2 rounded-[9px] border px-2.5 shadow-sm ${t.box}`}>
      {pulse ? (
        <span className="relative flex size-[13px] shrink-0 items-center justify-center">
          <span className="absolute size-2 animate-ping rounded-full bg-accent opacity-60" />
          <span className="size-2 rounded-full bg-accent" />
        </span>
      ) : (
        <Icon size={13} className={`shrink-0 ${t.icon}`} />
      )}
      <span className="min-w-0 flex-1 truncate text-xs font-medium text-ink" title={`${project}\n${title}`}>
        {text}
      </span>
      {state && <span className={`shrink-0 text-[11px] ${tone === "gray" ? "text-ink-4" : t.icon}`}>{state}</span>}
      <button
        type="button"
        onClick={() => store.openThread(threadId)}
        className={`flex shrink-0 items-center gap-1 text-[11px] font-medium hover:underline ${t.link}`}
      >
        {waiting ? "去批准" : "打开"}
      </button>
    </div>
  );
}
