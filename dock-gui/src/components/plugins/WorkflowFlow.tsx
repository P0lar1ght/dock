// 插件页里的工作流：「流程」画 agent 流程图（节点来自 rhai/outline），「源码」看脚本。
// 点流程图上的节点，右边看详情，能跳到源码那一行。
import { useState } from "react";
import { Workflow } from "lucide-react";
import { fileEditorEntry } from "../../features/registry";
import { FlowGraph, type Selection } from "../workflow/FlowGraph";
import { FlowInspector } from "../workflow/Inspector";
import { useOutline, type FlowOutline } from "./outline";

export interface WorkflowScript {
  name: string;
  description: string;
  whenToUse?: string | null;
  source: string;
  path?: string | null;
  script: string;
}

const SOURCE: Record<string, string> = { builtin: "内置", bundled: "随包", user: "用户级", project: "项目" };

export function WorkflowPane({ item }: { item: WorkflowScript }) {
  const [mode, setMode] = useState<"flow" | "code">("flow");
  // 从详情跳过来时编辑器滚到这一行（切到「源码」时编辑器重新挂上，同一行也会再定位）。
  const [jump, setJump] = useState<number | null>(null);
  const editor = fileEditorEntry();
  const tab = (key: "flow" | "code", text: string) => (
    <button
      type="button"
      onClick={() => setMode(key)}
      className={`motion-colors rounded-md px-2 py-0.5 text-[11.5px] ${mode === key ? "bg-white font-medium text-ink shadow-[0px_1px_2px_rgba(0,0,0,0.08)]" : "text-ink-3"}`}
    >
      {text}
    </button>
  );
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex shrink-0 items-center gap-2 border-b border-line px-6 py-3" data-tauri-drag-region>
        <span className="font-mono text-[15px] font-semibold text-ink">{item.name}</span>
        <span className="rounded-full bg-fill px-2 py-0.5 text-[11px] text-ink-3">{SOURCE[item.source] ?? item.source}</span>
        <span className="min-w-0 flex-1" />
        <div className="flex shrink-0 items-center rounded-lg bg-fill p-0.5">
          {tab("flow", "流程")}
          {tab("code", "源码")}
        </div>
      </div>
      {mode === "flow" ? (
        <WorkflowFlow
          name={item.name}
          description={item.description}
          whenToUse={item.whenToUse ?? null}
          script={item.script}
          onSource={(line) => {
            setJump(line);
            setMode("code");
          }}
        />
      ) : (
        <div className="flex min-h-0 flex-1 flex-col overflow-hidden">
          {item.path && <p className="shrink-0 truncate px-4 pt-2 font-mono text-[11px] text-ink-4">{item.path}</p>}
          {editor ? (
            <editor.Editor path={`${item.name}.rhai`} initial={item.script} line={jump} onChange={() => {}} onSave={() => {}} />
          ) : (
            <pre className="thin-scroll min-h-0 flex-1 overflow-auto px-4 py-3 font-mono text-[12.5px] text-ink">{item.script}</pre>
          )}
        </div>
      )}
    </div>
  );
}

export function WorkflowFlow({
  script,
  name,
  description,
  whenToUse = null,
  fixture,
  onSource,
}: {
  script: string;
  name?: string;
  description?: string;
  whenToUse?: string | null;
  /** 预览页不连 Dock，直接画这份大纲。 */
  fixture?: FlowOutline;
  onSource?: (line: number) => void;
}) {
  const live = useOutline(fixture ? null : script);
  const outline: FlowOutline = fixture ?? live;
  const error = fixture ? null : live.error;
  const loading = fixture ? false : live.loading;
  const [selected, setSelected] = useState<Selection | null>(null);
  const empty = !loading && !error && outline.nodes.length === 0;
  return (
    <div className="flex min-h-0 flex-1">
      <div className="thin-scroll min-h-0 min-w-0 flex-1 overflow-auto px-8 py-6">
        <div className="mx-auto flex max-w-[760px] flex-col">
          <div className="mb-1.5 flex items-center gap-2">
            <span className="flex size-7 items-center justify-center rounded-lg bg-[#e8e8ec] text-ink">
              <Workflow size={15} />
            </span>
            <span className="font-mono text-[15px] font-semibold text-ink">{name || outline.meta?.name || "工作流"}</span>
          </div>
          {(description || outline.meta?.description) && <p className="text-[12.5px] text-ink-2">{description || outline.meta?.description}</p>}
          {(whenToUse || outline.meta?.whenToUse) && <p className="mt-1 text-[12px] leading-relaxed text-ink-4">{whenToUse || outline.meta?.whenToUse}</p>}
          <div className="mt-6">
            {loading && <p className="text-[13px] text-ink-4">正在读 Rhai 语法树…</p>}
            {error && <p className="text-[13px] text-[#d70015]">{error}</p>}
            {empty && <p className="text-[13px] text-ink-4">这份脚本里没有子代理、阶段或结束这些步骤。</p>}
            {!loading && !error && !empty && (
              <FlowGraph
                outline={outline}
                selected={selected}
                onSelect={(next) => setSelected((prev) => (prev && prev.node === next.node && prev.spec === next.spec ? null : next))}
              />
            )}
          </div>
          <p className="mt-6 text-[11.5px] leading-relaxed text-ink-4">
            图是从脚本的 Rhai 语法树里读出来的 agent 流程，不是某一次跑出来的结果：只整理数据的分支、循环和辅助函数不画，完整逻辑看「源码」。
            {"{…}"} 是跑的时候才填进去的值。点子代理看它的提示词和要交回的字段。
          </p>
        </div>
      </div>
      {selected && <FlowInspector selection={selected} onClose={() => setSelected(null)} onSource={onSource ?? null} />}
    </div>
  );
}
