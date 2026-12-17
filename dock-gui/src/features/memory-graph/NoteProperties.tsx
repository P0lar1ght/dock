// 笔记抽屉里的属性块：frontmatter 里 Dock 认的字段（Dock 解析好给的 `meta`）排成一张表——
// 锚点、替代了谁 / 被谁替代（点了跳过去）、标签、来源会话（点了打开当时那个会话）。
// `modified` 不单列：抽屉头上已经有「几分钟前修改」（文件时间，通常是同一刻），原文里看得到。
// 原始 YAML 折起来留着。

import { useState } from "react";
import { ChevronRight, MessageSquareText } from "lucide-react";
import { Pill } from "../../components/settings/ui";
import { useDockStore } from "../../dock/store";
import type { MemoryGraph, MemoryNote, NoteMeta, NoteSource } from "./api";

/** 来源会话的写法（`<会话 id>` 或 `<会话 id>/subagents/<agent>`）里给人看的短名。 */
const shortRef = (ref: string) => ref.split("/")[0].slice(0, 8);

export function NoteProperties({
  note,
  meta,
  sources,
  graph,
  supersededBy,
  yaml,
  onSelect,
}: {
  note: MemoryNote;
  meta: NoteMeta | undefined;
  /** 来源会话解析好的（`memory/note/get` 给的）；老版本的 Dock 不给，就只列写法。 */
  sources: NoteSource[] | undefined;
  graph: MemoryGraph;
  /** 替代了这篇的那篇（同一 scope 里按文件名对出来的）。 */
  supersededBy: MemoryNote | undefined;
  /** frontmatter 原文（不含 `---`）。 */
  yaml: string;
  onSelect: (id: string) => void;
}) {
  const store = useDockStore();
  const [raw, setRaw] = useState(false);
  // `supersedes` 写的是文件名：同一 scope 里找那一篇，找不到就只写名字。
  const replaced = (meta?.supersedes ?? []).map((name) => ({
    name,
    note: graph.notes.find((n) => n.scope === note.scope && n.name.toLowerCase() === name.toLowerCase()),
  }));
  // 网关没给解析结果（老版本的 Dock）：只知道写法，不知道会话在不在——不能说成「已不在」。
  const known = sources !== undefined;
  const refs: NoteSource[] = sources ?? (meta?.sessions ?? []).map((ref) => ({ ref, exists: false }));
  const rows = [
    meta?.anchor && (
      <Row key="anchor" label="锚点">
        <span className="select-text break-all font-mono text-[11.5px] text-ink-2">{meta.anchor}</span>
      </Row>
    ),
    replaced.length > 0 && (
      <Row key="supersedes" label="替代了">
        {replaced.map((r) => (
          <NoteLink key={r.name} title={r.note?.title ?? r.name} onClick={r.note ? () => onSelect(r.note!.id) : undefined} />
        ))}
      </Row>
    ),
    supersededBy && (
      <Row key="superseded" label="已被替代">
        <NoteLink title={supersededBy.title} onClick={() => onSelect(supersededBy.id)} />
      </Row>
    ),
    (meta?.tags.length ?? 0) > 0 && (
      <Row key="tags" label="标签">
        {meta!.tags.map((t) => (
          <Pill key={t}>{t}</Pill>
        ))}
      </Row>
    ),
    refs.length > 0 && (
      <Row key="sources" label="来源会话">
        <div className="flex min-w-0 flex-col gap-0.5">
          {refs.map((s, i) => (
            <SourceRow
              key={s.ref}
              source={s}
              known={known}
              first={i === 0 && refs.length > 1}
              onOpen={s.exists && s.sessionId ? () => store.openSession(s.sessionId!) : undefined}
            />
          ))}
        </div>
      </Row>
    ),
  ].filter(Boolean);

  if (rows.length === 0 && !yaml.trim()) return null;
  return (
    <div className="flex flex-col rounded-lg border border-line-soft bg-fill" aria-label="笔记属性">
      {rows.length > 0 && <div className="flex flex-col gap-1.5 px-3 py-2.5">{rows}</div>}
      {yaml.trim() && (
        <>
          <button
            type="button"
            onClick={() => setRaw((v) => !v)}
            aria-expanded={raw}
            className={`flex items-center gap-1 px-3 py-1.5 text-left text-[11px] text-ink-4 hover:text-ink-2 ${rows.length > 0 ? "border-t border-line-soft" : ""}`}
          >
            <ChevronRight size={11} className={`shrink-0 transition-transform duration-150 ${raw ? "rotate-90" : ""}`} />
            frontmatter 原文
          </button>
          {raw && (
            <pre className="select-text whitespace-pre-wrap break-words px-3 pb-2.5 font-mono text-[11.5px] leading-[1.6] text-ink-3">
              {yaml.trimEnd()}
            </pre>
          )}
        </>
      )}
    </div>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex min-w-0 items-start gap-3">
      <span className="w-14 shrink-0 pt-px text-[11.5px] text-ink-4">{label}</span>
      <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">{children}</div>
    </div>
  );
}

function NoteLink({ title, onClick }: { title: string; onClick?: () => void }) {
  return onClick ? (
    <button type="button" onClick={onClick} className="min-w-0 truncate text-left text-[12px] font-medium text-accent hover:underline">
      {title}
    </button>
  ) : (
    <span className="min-w-0 truncate text-[12px] text-ink-4" title="同一范围里没有这篇">
      {title}
    </span>
  );
}

function SourceRow({
  source,
  known,
  first,
  onOpen,
}: {
  source: NoteSource;
  /** 会话在不在是网关查过的；`false` 时只列写法，不标「会话已不在」。 */
  known: boolean;
  first: boolean;
  onOpen?: () => void;
}) {
  const label = source.title || shortRef(source.ref);
  const extra = [source.agentId ? "子代理" : null, first ? "最初" : null].filter(Boolean).join(" · ");
  if (!onOpen) {
    return (
      <span className="flex min-w-0 items-center gap-1.5 text-[12px] text-ink-4" title={source.ref}>
        <MessageSquareText size={12} className="shrink-0" />
        <span className="truncate">{label}</span>
        <span className="shrink-0 text-[11px]">{!known ? extra : source.exists ? extra : "会话已不在"}</span>
      </span>
    );
  }
  return (
    <button
      type="button"
      onClick={onOpen}
      title={source.agentId ? `打开这个会话（子代理 ${source.agentId} 在里面）` : "打开这个会话"}
      className="flex min-w-0 items-center gap-1.5 text-left text-[12px] text-accent hover:underline"
    >
      <MessageSquareText size={12} className="shrink-0" />
      <span className="truncate font-medium">{label}</span>
      {extra && <span className="shrink-0 text-[11px] text-ink-4">{extra}</span>}
    </button>
  );
}
