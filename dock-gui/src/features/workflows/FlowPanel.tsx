// 右侧面板 `flow:<runId>`：这条 run 的脚本会做什么（启动时那一份）。
// 模型临时写的工作流不在插件页里，只有这里能看。

import { useState } from "react";
import { Workflow, X } from "lucide-react";

import { useWorkflows } from "../../dock/store";
import { IconButton } from "../../components/chrome";
import { PanelHeader } from "../../components/PanelHeader";
import { useRunOutline } from "../../components/plugins/outline";
import { FlowGraph } from "../../components/workflow/FlowGraph";
import type { PanelProps } from "../registry";

export function FlowPanel({ kind, sessionId, onClose, lead, controls }: PanelProps) {
  const runId = kind.slice("flow:".length);
  const run = useWorkflows(sessionId).byId[runId];
  return (
    <aside className="glass-pane enter-fade relative flex min-h-0 min-w-0 flex-1 flex-col bg-[#fafafa]">
      <PanelHeader className="flex h-11 shrink-0 items-center gap-2 border-b border-[#ececf0] px-3">
        {lead}
        <Workflow data-fold="title" size={16} className="shrink-0 text-[#636366]" />
        <span data-fold="title" className="shrink-0 text-[13px] font-semibold text-ink">
          {run ? `${run.title ?? run.name}的流程` : "流程"}
        </span>
        <div className="min-w-2 flex-1" data-tauri-drag-region />
        {controls}
        <span data-fold="end" className="mx-0.5 h-4 w-px bg-line" />
        <IconButton icon={X} label="关闭流程" fold="end" size={14} onClick={onClose} className="size-7 text-ink-4" />
      </PanelHeader>
      <div className="thin-scroll min-h-0 flex-1 overflow-auto px-5 py-4">
        {sessionId && run ? <RunFlow threadId={sessionId} runId={runId} /> : <p className="pt-8 text-center text-[13px] text-ink-4">当前会话里没有这次运行：切回起它的那个会话看；Dock 重启后记录也会清掉。</p>}
      </div>
    </aside>
  );
}

function RunFlow({ threadId, runId }: { threadId: string; runId: string }) {
  const { outline, error } = useRunOutline(threadId, runId);
  const [detail, setDetail] = useState(false);
  if (error) return <p className="text-[13px] text-[#c0392b]">{error}</p>;
  if (!outline) return <p className="text-[13px] text-ink-4">正在读脚本…</p>;
  if (!outline.nodes.length) return <p className="text-[13px] text-ink-4">这份脚本里没有子代理、阶段或结束这些步骤。</p>;
  return (
    <div className="flex flex-col gap-4">
      <FlowGraph outline={outline} detail={detail} />
      <button type="button" role="switch" aria-checked={detail} onClick={() => setDetail((d) => !d)} className="w-fit text-[12px] text-ink-4 hover:text-ink-2 hover:underline">
        {detail ? "收起判断细节" : "显示判断细节"}
      </button>
    </div>
  );
}
