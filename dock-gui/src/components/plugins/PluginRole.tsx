// 插件脚本注册的工具。字段来自 rhai/outline，这里只负责画。
import { Wrench } from "lucide-react";
import { useOutline, type PluginTool } from "./outline";

export function PluginRole({ source, fixture }: { source: string; fixture?: PluginTool[] }) {
  const live = useOutline(fixture ? null : source);
  const tools = fixture ?? live.tools;
  const error = fixture ? null : live.error;
  const loading = fixture ? false : live.loading;
  return (
    <div className="thin-scroll min-h-0 flex-1 overflow-auto px-8 py-6">
      <div className="mx-auto flex max-w-[720px] flex-col gap-3">
        <p className="text-[12.5px] text-ink-3">按 Rhai 语法树里的 host.register_tool 列。写在函数或闭包里的也算。不是字面量的表会标明，不猜运行时的值。</p>
        {loading && <p className="text-[13px] text-ink-4">正在读 Rhai 语法树…</p>}
        {error && <p className="text-[13px] text-[#d70015]">{error}</p>}
        {!loading && !error && tools.length === 0 && <p className="text-[13px] text-ink-4">这份脚本没有注册工具。</p>}
        {tools.map((tool, i) => (
          <ToolCard key={`${tool.name}-${i}`} tool={tool} />
        ))}
      </div>
    </div>
  );
}

function ToolCard({ tool }: { tool: PluginTool }) {
  const title = tool.name || (tool.dynamic ? "参数不是写死的" : "未写名字");
  return (
    <section className="flex flex-col gap-3 rounded-xl border border-line bg-white px-4 py-3 shadow-[0px_1px_0px_rgba(0,0,0,0.04)]">
      <div className="flex items-center gap-2">
        <Wrench size={14} className="text-ink-3" />
        <span className="font-mono text-[14px] font-semibold text-ink">{title}</span>
        {tool.hasView && <span className="rounded-full bg-fill px-2 py-0.5 text-[11px] text-ink-3">带工具卡</span>}
      </div>
      <p className="text-[13px] text-ink-2">{tool.description || "没有介绍"}</p>
      {tool.dynamic && <p className="text-[12.5px] text-ink-4">这份登记不是一张写死的表，参数要跑起来才知道。</p>}
      <div>
        <div className="mb-1 text-[11px] font-semibold text-ink-4">参数</div>
        {tool.params.length === 0 ? (
          <p className="text-[12.5px] text-ink-4">没有参数</p>
        ) : (
          <div className="overflow-hidden rounded-lg border border-line-soft">
            {tool.params.map((p) => (
              <div key={p.name} className="grid grid-cols-[minmax(0,1.2fr)_minmax(0,0.8fr)_auto] gap-2 border-b border-line-soft px-3 py-2 last:border-b-0">
                <span className="truncate font-mono text-[12.5px] text-ink">{p.name}</span>
                <span className="truncate text-[12px] text-ink-3">
                  {p.type}
                  {p.enumValues.length > 0 ? ` · ${p.enumValues.join(" / ")}` : ""}
                </span>
                <span className="text-[11px] text-ink-4">{p.required ? "必填" : "可选"}</span>
                {p.description && <span className="col-span-3 text-[12px] text-ink-3">{p.description}</span>}
              </div>
            ))}
          </div>
        )}
      </div>
      <div>
        <div className="mb-1 text-[11px] font-semibold text-ink-4">响应</div>
        <p className="text-[12.5px] text-ink-2">
          {tool.returns !== null ? `execute 返回 “${tool.returns}”。` : "返回值由 execute 函数当场算，脚本里没有另写一份响应结构。"}
        </p>
      </div>
    </section>
  );
}
