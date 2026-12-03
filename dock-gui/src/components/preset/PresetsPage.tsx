// 侧栏「Agent 预设」整页：左边列出全部预设（我的 / 内置），右边就地新建和编辑（PresetStudio）。
// 别处要打开这一页走 `dock:open-presets { id?, create? }`（App 接，换 `intent`）。
// 换预设、新建之前先问编辑器（有没保存的改动就弹确认）。

import { useEffect, useMemo, useRef, useState } from "react";
import { Bot, Plus, Search, X } from "lucide-react";
import type { PresetOption } from "../../model";
import { useApp } from "../../dock/store";
import { EmptyCard, GroupHeading, NavPageShell } from "../navPage";
import { presetIcon } from "../presetIcon";
import { PresetStudio, hasCreateStash, hasEditStash, targetKey, type EditorHandle, type EditorTarget } from "./PresetStudio";

/** 别处想让这一页打开什么：某个预设，或新建一个。`key` 每次不同，同一个请求连点也认。 */
export interface PresetPageIntent {
  id?: string;
  create?: boolean;
  key: number;
}

/** 上次在这一页开着的（离开整页再回来接着看它，没保存的草稿也就接上了）。 */
let lastTarget: EditorTarget | null = null;

export function PresetsPage({
  insetLeft,
  intent,
  defaultPreset,
  onOpenMcp,
  onStartChat,
}: {
  insetLeft: boolean;
  intent: PresetPageIntent | null;
  /** 新对话默认用的那个：没指定打开谁时先看它。 */
  defaultPreset: string | null;
  onOpenMcp: () => void;
  onStartChat: (presetId: string) => void;
}) {
  const presets = useApp().presets;
  const [query, setQuery] = useState("");
  const editor = useRef<EditorHandle>(null);
  const initial = (): EditorTarget | null => {
    if (intent?.create) return { kind: "create" };
    if (intent?.id) return { kind: "edit", id: intent.id };
    if (lastTarget && (lastTarget.kind === "create" || presets.some((p) => p.id === (lastTarget as { id: string }).id))) return lastTarget;
    if (hasCreateStash()) return { kind: "create" };
    const id = presets.find((p) => p.id === defaultPreset)?.id ?? presets[0]?.id;
    return id ? { kind: "edit", id } : null;
  };
  const [target, setTarget] = useState<EditorTarget | null>(initial);
  useEffect(() => {
    lastTarget = target;
  }, [target]);
  // 同一个编辑对象要重挂（恢复内置之后现读盘）时换号。
  const [nonce, setNonce] = useState(0);
  // 预设列表晚到（刚连上）：等它到了再选默认的那个。
  useEffect(() => {
    if (!target && presets.length) setTarget(initial());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presets.length]);

  const open = (next: EditorTarget | null) => {
    const switching = !target || !next || targetKey(next) !== targetKey(target);
    if (!switching) return;
    const go = () => setTarget(next);
    if (editor.current) editor.current.guard(go);
    else go();
  };

  // 别处又发来一次「打开某个 / 新建」（页已经开着）。
  const handled = useRef(intent?.key ?? 0);
  useEffect(() => {
    if (!intent || intent.key === handled.current) return;
    handled.current = intent.key;
    open(intent.create ? { kind: "create" } : intent.id ? { kind: "edit", id: intent.id } : null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [intent]);

  const q = query.trim().toLowerCase();
  const visible = presets.filter(
    (p) => !q || p.label.toLowerCase().includes(q) || p.id.toLowerCase().includes(q) || p.description.toLowerCase().includes(q),
  );
  const mine = visible.filter((p) => !p.builtin);
  const builtin = visible.filter((p) => p.builtin);
  const selectedId = target?.kind === "edit" ? target.id : null;
  const creating = target?.kind === "create";
  const studioKey = useMemo(() => (target ? `${targetKey(target)}#${nonce}` : "none"), [target, nonce]);

  return (
    <NavPageShell
      title="Agent 预设"
      subtitle="新对话时选一个预设。这里建和改它的人设、工具、技能、MCP 服务、行为插件、子代理和开场示例"
      insetLeft={insetLeft}
      actions={
        <button
          type="button"
          onClick={() => open({ kind: "create" })}
          className="motion-colors flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3.5 text-[13px] font-medium text-white shadow hover:bg-[#0077ed] active:scale-[0.98]"
        >
          <Plus size={14} />
          新建预设
        </button>
      }
    >
      <div className="flex min-h-0 flex-1">
        <aside className="flex w-[264px] shrink-0 flex-col border-r border-[#ececf0] bg-[#fbfbfd]">
          <label className="mx-3 mt-3 flex h-8 shrink-0 items-center gap-2 rounded-lg border border-line-strong bg-white px-2.5">
            <Search size={14} className="shrink-0 text-ink-4" />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索预设"
              className="min-w-0 flex-1 bg-transparent text-[12.5px] text-ink outline-none select-text placeholder:text-ink-4"
            />
            {query && (
              <button type="button" title="清空" onClick={() => setQuery("")} className="text-ink-4 hover:text-ink">
                <X size={12} />
              </button>
            )}
          </label>
          <div className="thin-scroll flex min-h-0 flex-1 flex-col gap-4 overflow-y-auto px-2 py-3">
            {(creating || hasCreateStash()) && !q && (
              <button
                type="button"
                onClick={() => open({ kind: "create" })}
                className={`motion-colors enter-fade flex items-center gap-2.5 rounded-lg border border-dashed px-2.5 py-2 text-left ${
                  creating ? "border-accent bg-[#0a84ff0d]" : "border-[#d1d1d6] hover:bg-hover"
                }`}
              >
                <span className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-[#f5f3ff] text-[#7c3aed]">
                  <Plus size={14} />
                </span>
                <span className="flex min-w-0 flex-col">
                  <span className="text-[13px] font-medium text-ink">新预设</span>
                  <span className="text-[11px] text-ink-4">还没创建</span>
                </span>
              </button>
            )}
            <Group title="我的" items={mine} selected={selectedId} onPick={(id) => open({ kind: "edit", id })} empty={q ? null : "还没有自己的预设"} />
            <Group title="内置" items={builtin} selected={selectedId} onPick={(id) => open({ kind: "edit", id })} empty={null} />
            {q && visible.length === 0 && <span className="px-2 text-xs text-ink-4">没有匹配「{query.trim()}」的预设</span>}
          </div>
        </aside>
        <div className="relative flex min-h-0 min-w-0 flex-1">
          {target ? (
            <PresetStudio
              key={studioKey}
              ref={editor}
              target={target}
              presets={presets}
              onSaved={(id) => setTarget({ kind: "edit", id })}
              onCancelCreate={() => {
                const id = presets.find((p) => p.id === defaultPreset)?.id ?? presets[0]?.id;
                setTarget(id ? { kind: "edit", id } : null);
              }}
              onDeleted={(id) => {
                // 恢复内置：它还在，重读一遍；删掉的：回到默认预设。
                if (presets.some((p) => p.id === id && p.builtin)) setNonce((n) => n + 1);
                else {
                  const next = presets.find((p) => p.id !== id && p.id === defaultPreset)?.id ?? presets.find((p) => p.id !== id)?.id;
                  setTarget(next ? { kind: "edit", id: next } : null);
                }
              }}
              onOpenMcp={onOpenMcp}
              onStartChat={onStartChat}
            />
          ) : (
            <EmptyCard icon={Bot} title="选一个预设，或新建一个" body="预设决定一个 Agent 的人设、能用的工具和技能、接哪些服务、带哪些子代理。">
              <button
                type="button"
                onClick={() => open({ kind: "create" })}
                className="motion-colors mt-1 flex h-8 items-center gap-1.5 rounded-lg bg-accent px-3.5 text-[13px] font-medium text-white shadow hover:bg-[#0077ed]"
              >
                <Plus size={14} />
                新建预设
              </button>
            </EmptyCard>
          )}
        </div>
      </div>
    </NavPageShell>
  );
}

function Group({
  title,
  items,
  selected,
  onPick,
  empty,
}: {
  title: string;
  items: PresetOption[];
  selected: string | null;
  onPick: (id: string) => void;
  empty: string | null;
}) {
  if (items.length === 0 && !empty) return null;
  return (
    <div className="flex flex-col gap-1">
      <GroupHeading title={title} count={items.length} />
      {items.length === 0 && <span className="px-2 py-1 text-[11.5px] text-ink-4">{empty}</span>}
      {items.map((p) => {
        const Icon = presetIcon(p.id);
        const on = p.id === selected;
        const tag = !p.available ? "损坏" : p.builtin && p.origin !== "shipped" ? "已修改" : p.origin === "project" ? "项目" : null;
        const pending = !on && hasEditStash(p.id);
        return (
          <button
            key={p.id}
            type="button"
            onClick={() => onPick(p.id)}
            className={`motion-colors flex items-center gap-2.5 rounded-lg px-2.5 py-2 text-left ${on ? "bg-white shadow-sm ring-1 ring-line-strong" : "hover:bg-hover"}`}
          >
            <span className={`flex size-7 shrink-0 items-center justify-center rounded-lg ${on ? "bg-accent text-white" : "bg-[#f2f2f7] text-ink-2"}`}>
              <Icon size={14} />
            </span>
            <span className="flex min-w-0 flex-1 flex-col">
              <span className="flex items-center gap-1.5">
                <span className={`truncate text-[13px] ${on ? "font-semibold text-ink" : "font-medium text-ink-2"}`}>{p.label}</span>
                {pending && <span title="有没保存的改动" className="size-1.5 shrink-0 rounded-full bg-[#ff9500]" />}
                {tag && (
                  <span
                    className={`shrink-0 rounded px-1 py-px text-[10px] font-medium ${
                      tag === "损坏" ? "bg-[#fff1f0] text-[#ff3b30]" : "bg-[#f2f2f7] text-ink-4"
                    }`}
                  >
                    {tag}
                  </span>
                )}
              </span>
              <span className={`truncate text-[11px] ${p.error ? "text-[#c0392b]" : "text-ink-4"}`}>{p.error ?? (p.description || p.id)}</span>
            </span>
          </button>
        );
      })}
    </div>
  );
}
