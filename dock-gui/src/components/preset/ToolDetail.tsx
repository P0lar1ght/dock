// 一个工具的完整说明：发给模型的描述原文 + 参数表（按 `tool/catalog` 给的 JSON Schema 画）。
// 预设配置时逐个看清工具干什么、收什么参数；工具行和 MCP 服务下的工具都用它。

import { useState } from "react";
import { ChevronRight } from "lucide-react";
import type { CatalogTool } from "../../model";

interface Schema {
  type?: string | string[];
  description?: string;
  enum?: unknown[];
  items?: Schema;
  properties?: Record<string, Schema>;
  required?: string[];
  default?: unknown;
  anyOf?: Schema[];
  oneOf?: Schema[];
}

interface Row {
  path: string;
  type: string;
  required: boolean;
  description: string;
  enumValues: string[];
  fallback: string | null;
}

const show = (v: unknown) => (typeof v === "string" ? v : JSON.stringify(v));

function typeLabel(s: Schema | undefined): string {
  if (!s) return "any";
  const alts = s.anyOf ?? s.oneOf;
  if (alts?.length) return alts.map(typeLabel).join(" | ");
  const t = Array.isArray(s.type) ? s.type.join(" | ") : s.type;
  if (t === "array") return `array<${typeLabel(s.items)}>`;
  return t ?? (s.enum ? "enum" : s.properties ? "object" : "any");
}

/** 参数摊成行；对象 / 对象数组往下展开两层（`a.b`、`a[].b`）。 */
function rows(schema: Schema | undefined, prefix = "", depth = 0): Row[] {
  const props = schema?.properties;
  if (!props) return [];
  const required = new Set(schema?.required ?? []);
  return Object.entries(props).flatMap(([name, s]) => {
    const path = `${prefix}${name}`;
    const row: Row = {
      path,
      type: typeLabel(s),
      required: required.has(name),
      description: s.description ?? "",
      enumValues: (s.enum ?? []).map(show),
      fallback: s.default === undefined ? null : show(s.default),
    };
    if (depth >= 2) return [row];
    if (s.properties) return [row, ...rows(s, `${path}.`, depth + 1)];
    if (s.items?.properties) return [row, ...rows(s.items, `${path}[].`, depth + 1)];
    return [row];
  });
}

/** 描述原文 + 参数表。老 Dock 不给这两项时说清楚。 */
export function ToolDetail({ tool }: { tool: CatalogTool }) {
  if (tool.description === undefined) {
    return <span className="text-[11.5px] text-ink-4">这个 Dock 版本不给完整描述和参数，升级后能看到。</span>;
  }
  const params = rows((tool.parameters ?? undefined) as Schema | undefined);
  return (
    <div className="enter-fade flex flex-col gap-2.5">
      <div className="flex flex-col gap-1">
        <span className="text-[11px] font-semibold text-ink-4">描述（发给模型的原文）</span>
        <p className="thin-scroll max-h-[220px] overflow-y-auto whitespace-pre-wrap rounded-md bg-[#f7f7f8] px-2.5 py-2 font-mono text-[11.5px] leading-relaxed text-ink-2 select-text">
          {tool.description || "（没有描述）"}
        </p>
      </div>
      <div className="flex flex-col gap-1">
        <span className="text-[11px] font-semibold text-ink-4">参数{params.length ? ` (${params.length})` : ""}</span>
        {params.length === 0 ? (
          <span className="text-[11.5px] text-ink-4">不收参数。</span>
        ) : (
          <div className="overflow-hidden rounded-md border border-line-strong">
            <table className="w-full table-fixed text-left text-[11.5px]">
              <thead className="bg-[#f7f7f8] text-ink-4">
                <tr>
                  <th className="w-[30%] px-2.5 py-1.5 font-medium">参数</th>
                  <th className="w-[18%] px-2.5 py-1.5 font-medium">类型</th>
                  <th className="w-[52px] whitespace-nowrap px-2.5 py-1.5 font-medium">必填</th>
                  <th className="px-2.5 py-1.5 font-medium">说明</th>
                </tr>
              </thead>
              <tbody>
                {params.map((r) => (
                  <tr key={r.path} className="border-t border-line-soft align-top">
                    <td className="break-all px-2.5 py-1.5 font-mono text-ink">{r.path}</td>
                    <td className="break-all px-2.5 py-1.5 font-mono text-ink-3">{r.type}</td>
                    <td className="px-2.5 py-1.5">{r.required ? <span className="font-medium text-[#c26a00]">是</span> : <span className="text-ink-4">否</span>}</td>
                    <td className="px-2.5 py-1.5 text-ink-2 select-text">
                      <span className="whitespace-pre-wrap">{r.description || "—"}</span>
                      {r.enumValues.length > 0 && (
                        <span className="mt-1 flex flex-wrap gap-1">
                          {r.enumValues.map((v) => (
                            <span key={v} className="rounded bg-[#f2f2f7] px-1.5 py-px font-mono text-[10.5px] text-ink-3">
                              {v}
                            </span>
                          ))}
                        </span>
                      )}
                      {r.fallback !== null && <span className="mt-1 block font-mono text-[10.5px] text-ink-4">默认 {r.fallback}</span>}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  );
}

/** 「描述与参数」展开钮：行尾一个小箭头，点了转 90°。 */
export function DetailToggle({ open, onToggle, label = "描述与参数" }: { open: boolean; onToggle: () => void; label?: string }) {
  return (
    <button
      type="button"
      aria-expanded={open}
      title={open ? `收起${label}` : `查看${label}`}
      onClick={onToggle}
      className={`motion-colors flex shrink-0 items-center gap-0.5 rounded-md px-1.5 py-0.5 text-[10.5px] font-medium ${
        open ? "bg-[#0a84ff1a] text-accent" : "text-ink-4 hover:bg-hover hover:text-ink"
      }`}
    >
      <ChevronRight size={11} className={`transition-transform duration-[var(--dur-fast)] ${open ? "rotate-90" : ""}`} />
      详情
    </button>
  );
}

/** 只看不选的一行工具（MCP 服务下面列它的工具）：名字、简介，展开看描述与参数。 */
export function ToolInfoRow({ tool, name }: { tool: CatalogTool; name?: string }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="flex flex-col gap-2 rounded-lg border border-line-strong bg-white px-2.5 py-2">
      <div className="flex items-center justify-between gap-3">
        <span className="flex min-w-0 flex-col">
          <span className="truncate font-mono text-[12px] text-ink">{name ?? tool.name}</span>
          <span className="truncate text-[11px] text-ink-4">{tool.summary}</span>
        </span>
        <DetailToggle open={open} onToggle={() => setOpen((v) => !v)} />
      </div>
      {open && <ToolDetail tool={tool} />}
    </div>
  );
}
