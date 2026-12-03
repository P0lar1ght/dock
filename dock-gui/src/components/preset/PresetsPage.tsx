// 侧栏「Agent 预设」整页。配置是主角：左栏顶上是「当前预设 ▾」切换器（点开搜索、分我的 / 内置）
// 和「新建预设」，下面接编辑器的分区导航；右边整块给配置区（PresetStudio）。没有单独的页标题行。
// 别处要打开这一页走 `dock:open-presets { id?, create? }`（App 接，换 `intent`）。
// 换预设、新建之前先问编辑器（有没保存的改动就弹确认）。

import { useEffect, useMemo, useRef, useState } from "react";
import { Bot, Check, ChevronsUpDown, Plus, Search, X } from "lucide-react";
import type { PresetOption } from "../../model";
import { useApp } from "../../dock/store";
import { EmptyCard } from "../navPage";
import { Popover } from "../Popover";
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

  // 别处又发来一次「打开某个 / 新建」（页已经开着）。既没 `id` 也没 `create`（品牌菜单、
  // 新对话页的「管理 Agent 预设…」）只是打开这一页：正在配的那个不动。
  const handled = useRef(intent?.key ?? 0);
  useEffect(() => {
    if (!intent || intent.key === handled.current) return;
    handled.current = intent.key;
    if (intent.create) open({ kind: "create" });
    else if (intent.id) open({ kind: "edit", id: intent.id });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [intent]);

  const studioKey = useMemo(() => (target ? `${targetKey(target)}#${nonce}` : "none"), [target, nonce]);
  const sidebarTop = (
    <div className="flex shrink-0 flex-col gap-2 border-b border-line px-2.5 pb-3 pt-3" data-tauri-drag-region>
      <PresetSwitcher presets={presets} target={target} onPick={(id) => open({ kind: "edit", id })} onCreate={() => open({ kind: "create" })} />
      <button
        type="button"
        onClick={() => open({ kind: "create" })}
        className={`motion-colors flex h-8 items-center justify-center gap-1.5 rounded-lg text-[12.5px] font-medium ${
          target?.kind === "create" ? "bg-[#0a84ff1a] text-accent" : "border border-line-strong bg-white text-ink shadow-sm hover:bg-hover"
        }`}
      >
        <Plus size={13} />
        {target?.kind === "create" ? "正在新建" : hasCreateStash() ? "接着新建" : "新建预设"}
      </button>
    </div>
  );

  return (
    <div
      className={`glass-pane glass-page enter-fade absolute inset-0 z-20 flex min-h-0 min-w-0 flex-col bg-white ${insetLeft ? "pt-11" : ""}`}
      data-tauri-drag-region
    >
      {target ? (
        <PresetStudio
          key={studioKey}
          ref={editor}
          target={target}
          presets={presets}
          sidebarTop={sidebarTop}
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
        <div className="flex min-h-0 flex-1">
          <aside className="flex w-[232px] shrink-0 flex-col border-r border-line bg-sidebar">{sidebarTop}</aside>
          <EmptyCard icon={Bot} title="选一个预设，或新建一个" body="预设决定一个 Agent 的人设、能用的工具和技能、接哪些服务、带哪些子代理。" />
        </div>
      )}
    </div>
  );
}

/** 「当前预设 ▾」：显示正在配的那个；点开搜索、按我的 / 内置分组切换。 */
function PresetSwitcher({
  presets,
  target,
  onPick,
  onCreate,
}: {
  presets: PresetOption[];
  target: EditorTarget | null;
  onPick: (id: string) => void;
  onCreate: () => void;
}) {
  const [query, setQuery] = useState("");
  const creating = target?.kind === "create";
  const current = target?.kind === "edit" ? presets.find((p) => p.id === target.id) : undefined;
  const Icon = creating ? Plus : presetIcon(current?.id ?? null);
  const q = query.trim().toLowerCase();
  const visible = presets.filter(
    (p) => !q || p.label.toLowerCase().includes(q) || p.id.toLowerCase().includes(q) || p.description.toLowerCase().includes(q),
  );
  const groups = [
    { title: "我的", items: visible.filter((p) => !p.builtin) },
    { title: "内置", items: visible.filter((p) => p.builtin) },
  ];
  return (
    <Popover
      title="选择要配置的预设"
      side="bottom"
      align="left"
      wrapperClassName="w-full"
      className="flex w-full items-center gap-2.5 rounded-xl border border-line-strong bg-white px-2.5 py-2 text-left shadow-sm hover:border-[#d1d1d6]"
      panelClassName="w-[300px] max-h-[min(520px,70vh)]"
      trigger={
        <>
          <span className={`flex size-8 shrink-0 items-center justify-center rounded-lg ${creating ? "bg-[#f5f3ff] text-[#7c3aed]" : "bg-accent text-white"}`}>
            <Icon key={current?.id ?? "create"} size={16} className="pop-in" />
          </span>
          <span className="flex min-w-0 flex-1 flex-col">
            <span className="truncate text-[13.5px] font-semibold text-ink">{creating ? "新预设" : (current?.label ?? "选一个预设")}</span>
            <span className="truncate text-[11px] text-ink-4">{creating ? "还没创建" : current ? originLabel(current) : `${presets.length} 个预设`}</span>
          </span>
          <ChevronsUpDown size={14} className="shrink-0 text-ink-4" />
        </>
      }
    >
      {(close) => (
        <div className="flex flex-col">
          <label className="mx-2 mb-1 mt-1 flex h-8 shrink-0 items-center gap-2 rounded-lg border border-line-strong bg-white px-2.5">
            <Search size={13} className="shrink-0 text-ink-4" />
            <input
              autoFocus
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
          {groups.map(
            ({ title, items }) =>
              items.length > 0 && (
                <div key={title} className="flex flex-col py-1">
                  <span className="px-3 pb-1 pt-1 text-[11px] font-semibold tracking-[0.25px] text-ink-4">
                    {title} <span className="font-medium text-[#aeaeb2]">{items.length}</span>
                  </span>
                  {items.map((p) => (
                    <SwitcherRow
                      key={p.id}
                      preset={p}
                      on={target?.kind === "edit" && target.id === p.id}
                      onPick={() => {
                        close();
                        setQuery("");
                        onPick(p.id);
                      }}
                    />
                  ))}
                </div>
              ),
          )}
          {q && visible.length === 0 && <span className="px-3 py-2 text-xs text-ink-4">没有匹配「{query.trim()}」的预设</span>}
          <div className="mt-1 border-t border-line-soft px-1.5 pt-1">
            <button
              type="button"
              onClick={() => {
                close();
                onCreate();
              }}
              className="motion-colors flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-[12.5px] font-medium text-accent hover:bg-hover"
            >
              <Plus size={13} />
              {hasCreateStash() ? "接着新建（还没创建）" : "新建预设"}
            </button>
          </div>
        </div>
      )}
    </Popover>
  );
}

function originLabel(p: PresetOption): string {
  if (!p.available) return "文件损坏";
  if (p.builtin) return p.origin === "shipped" ? "系统内置" : "内置 · 已修改";
  return p.origin === "project" ? "项目" : "我的";
}

function SwitcherRow({ preset: p, on, onPick }: { preset: PresetOption; on: boolean; onPick: () => void }) {
  const Icon = presetIcon(p.id);
  const pending = hasEditStash(p.id);
  const tag = !p.available ? "损坏" : p.builtin && p.origin !== "shipped" ? "已修改" : null;
  return (
    <button
      type="button"
      onClick={onPick}
      className={`motion-colors mx-1.5 flex items-center gap-2.5 rounded-md px-2 py-1.5 text-left ${on ? "bg-[#0a84ff12]" : "hover:bg-hover"}`}
    >
      <span className={`flex size-6 shrink-0 items-center justify-center rounded-md ${on ? "bg-accent text-white" : "bg-[#f2f2f7] text-ink-2"}`}>
        <Icon size={13} />
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span className="flex items-center gap-1.5">
          <span className={`truncate text-[12.5px] ${on ? "font-semibold text-ink" : "font-medium text-ink-2"}`}>{p.label}</span>
          {tag && (
            <span className={`shrink-0 rounded px-1 py-px text-[10px] font-medium ${tag === "损坏" ? "bg-[#fff1f0] text-[#ff3b30]" : "bg-[#f2f2f7] text-ink-4"}`}>
              {tag}
            </span>
          )}
          {pending && <span title="有没保存的改动" className="size-1.5 shrink-0 rounded-full bg-[#ff9500]" />}
        </span>
        <span className={`truncate text-[11px] ${p.error ? "text-[#c0392b]" : "text-ink-4"}`}>{p.error ?? (p.description || p.id)}</span>
      </span>
      {on && <Check size={13} className="shrink-0 text-accent" />}
    </button>
  );
}
