// Excalidraw 风格的画布标注与组织原语：
// - ZoneCard（手绘区域框 / Frame）：虚线手绘边界 + 左上角手写标题牌，内部事件穿透给画布与卡片，
//   拖动标题或边框时连带框内的会话与便签一起走，支持一键整理框内与 @框内全部。
// - NoteCard（空间便签 / Sticky Note）：手绘外框 + 右上小折角 + 手写字，支持双击编辑、换纸色、发给选中会话。

import { memo, useEffect, useRef, useState, type CSSProperties } from "react";
import { NodeResizer, useViewportStore, type Node, type NodeProps } from "@xyflow/react";
import { AtSign, CornerDownLeft, LayoutGrid, X } from "lucide-react";
import {
  NOTE_DEFAULT_H,
  NOTE_DEFAULT_W,
  NOTE_MIN_H,
  NOTE_MIN_W,
  ZONE_DEFAULT_H,
  ZONE_DEFAULT_W,
  ZONE_MIN_H,
  ZONE_MIN_W,
  type NoteItem,
  type ZoneItem,
} from "./layout";
import { FAR_ZOOM, SelectionBox, useActions } from "./nodes";
import { RoughShape, seedOf } from "./rough";
import { NOTE_TONES, PRIMARY, ROUGHNESS, STROKE, TONES, TYPE, ZONE_TONES, ex, type NoteColor, type ZoneColor } from "./theme";
import { withAlpha } from "../../dock/colors";
import { imeComposing } from "../../dock/ime";

export type ZoneNodeData = {
  zone: ZoneItem;
  /** 框内包含的会话数量及状态统计。 */
  count: number;
  running: number;
  waiting: number;
  autoEdit?: boolean;
};
export type ZoneNode = Node<ZoneNodeData, "zone">;

export type NoteNodeData = {
  note: NoteItem;
  autoEdit?: boolean;
  /** 是否有可用的发送按钮（非空内容）。 */
  hasTarget?: boolean;
};
export type NoteNode = Node<NoteNodeData, "note">;

const ZONE_COLORS: ZoneColor[] = ["violet", "blue", "green", "amber", "gray"];
const NOTE_COLORS: NoteColor[] = ["yellow", "violet", "blue", "green", "pink"];

export const ZoneCard = memo(function ZoneCard({ data, width, height, selected }: NodeProps<ZoneNode>) {
  const act = useActions();
  const { zone, count, running, waiting, autoEdit } = data;
  const tone = ZONE_TONES[zone.color] ?? ZONE_TONES.violet;
  const w = width ?? zone.w ?? ZONE_DEFAULT_W;
  const h = height ?? zone.h ?? ZONE_DEFAULT_H;
  const zoom = useViewportStore((v) => v.transform[2]);
  const far = zoom < FAR_ZOOM;

  const [editing, setEditing] = useState(!!autoEdit);
  const [draft, setDraft] = useState(zone.title);
  const inputRef = useRef<HTMLInputElement>(null);
  // 这一次改名已经定了（回车 / 失焦 / Esc 只认第一下）：Esc 之后输入框卸掉时的失焦不能
  // 再把改动交上去，回车后的失焦也不重复提交。
  const settled = useRef(false);

  useEffect(() => {
    setDraft(zone.title);
  }, [zone.title]);

  useEffect(() => {
    if (autoEdit) setEditing(true);
  }, [autoEdit]);

  useEffect(() => {
    if (!editing) return;
    settled.current = false;
    const t = window.setTimeout(() => {
      inputRef.current?.focus();
      inputRef.current?.select();
    }, 20);
    return () => window.clearTimeout(t);
  }, [editing]);

  const commitTitle = () => {
    if (settled.current) return;
    settled.current = true;
    setEditing(false);
    const next = draft.trim() || "未命名分区";
    setDraft(next);
    if (next !== zone.title) act.updateZone(zone.id, { title: next });
  };

  // 远观缩小时：保留淡框与放大手写标题，一眼看清区域分布。
  const px = (screen: number) => Math.round(screen / Math.max(zoom, 0.1));

  return (
    <div className="group/zone relative select-none" style={{ width: w, height: h }}>
      <NodeResizer
        minWidth={ZONE_MIN_W}
        minHeight={ZONE_MIN_H}
        color={PRIMARY}
        handleClassName="sw-resize-handle"
        lineClassName="sw-resize-line"
        onResizeEnd={(_e, p) => act.updateZone(zone.id, { x: Math.round(p.x), y: Math.round(p.y), w: Math.round(p.width), h: Math.round(p.height) })}
      />

      {/* 内部底色与手绘虚线框：不拦截指针，留给里面的平移与框选 */}
      <div className="pointer-events-none absolute inset-0 rounded-[16px]" style={{ background: far ? withAlpha(tone.tag, "88") : tone.bg }}>
        <RoughShape
          width={w}
          height={h}
          seed={seedOf(`zone:${zone.id}`)}
          stroke={selected ? PRIMARY : tone.stroke}
          strokeWidth={selected ? STROKE.error : STROKE.card}
          roughness={ROUGHNESS.frame}
          radius={16}
          dashed
          drawKey={`zone:${zone.id}`}
        />
      </div>

      {/* 四边 10px 透明拖手带（符合 Excalidraw Frame 体验：拖边或拖标签移动整个区域） */}
      <div className="sw-zone-drag pointer-events-auto absolute inset-x-3 -top-[5px] h-[12px] cursor-grab active:cursor-grabbing" />
      <div className="sw-zone-drag pointer-events-auto absolute inset-x-3 -bottom-[5px] h-[12px] cursor-grab active:cursor-grabbing" />
      <div className="sw-zone-drag pointer-events-auto absolute inset-y-3 -left-[5px] w-[12px] cursor-grab active:cursor-grabbing" />
      <div className="sw-zone-drag pointer-events-auto absolute inset-y-3 -right-[5px] w-[12px] cursor-grab active:cursor-grabbing" />

      {/* 左上角标题标签（也是拖手；双击改名）；远观时升级为居中的战略区片标题牌 */}
      {far ? (
        <div className="sw-zone-drag pointer-events-auto absolute inset-x-0 -top-[10px] flex cursor-grab flex-col items-start px-3 active:cursor-grabbing" style={{ top: -px(36) }}>
          <div className="flex items-center gap-2 rounded-lg px-2 py-0.5" style={{ background: withAlpha(tone.tag, "dd") }}>
            <span className="sw-hand font-semibold leading-none" style={{ color: tone.stroke, fontSize: px(20) }}>
              {zone.title}
            </span>
            {count > 0 && (
              <span className="sw-hand leading-none" style={{ color: tone.stroke, fontSize: px(14) }}>
                {count} 项
              </span>
            )}
            {running > 0 && (
              <span className="sw-hand leading-none" style={{ color: TONES.running.text, fontSize: px(13) }}>
                · {running} 跑
              </span>
            )}
            {waiting > 0 && (
              <span className="sw-hand leading-none font-semibold" style={{ color: TONES.waiting.text, fontSize: px(13) }}>
                · {waiting} 等
              </span>
            )}
          </div>
        </div>
      ) : (
        <div
          onDoubleClick={(e) => {
            e.stopPropagation();
            setEditing(true);
          }}
          title="拖动移动整个分区（含框内卡片）· 双击改名"
          className="sw-zone-drag pointer-events-auto absolute -top-[30px] left-1 flex h-[26px] max-w-[70%] cursor-grab items-center gap-1.5 rounded-[8px] border px-2.5 shadow-xs active:cursor-grabbing"
          style={{ background: tone.tag, borderColor: selected ? PRIMARY : tone.stroke }}
        >
          <span className="size-2 shrink-0 rounded-full" style={{ background: tone.stroke }} />
          {editing ? (
            <input
              ref={inputRef}
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={commitTitle}
              onKeyDown={(e) => {
                e.stopPropagation();
                if (imeComposing(e)) return;
                if (e.key === "Enter") commitTitle();
                else if (e.key === "Escape") {
                  settled.current = true;
                  setDraft(zone.title);
                  setEditing(false);
                }
              }}
              className="nodrag nopan sw-hand w-[140px] bg-transparent text-[15px] leading-none text-ink outline-none"
            />
          ) : (
            <span className="sw-hand truncate text-[15px] leading-none text-ink">{zone.title}</span>
          )}
          {count > 0 && (
            <span className="shrink-0 text-[11px] tabular-nums text-ink-3">
              · {count}
              {running > 0 ? ` (${running}跑)` : ""}
              {waiting > 0 ? ` (${waiting}等)` : ""}
            </span>
          )}
        </div>
      )}

      {/* 右上角快捷操作条（悬停边/标签或选中时显示） */}
      {!far && (
        <div
          className={`nodrag nopan pointer-events-auto absolute -top-[32px] right-1 flex items-center gap-1 rounded-[9px] bg-white px-1.5 py-1 shadow-sm transition-opacity sw-island ${
            selected ? "opacity-100" : "opacity-0 group-hover/zone:opacity-100"
          }`}
        >
          {ZONE_COLORS.map((c) => (
            <button
              key={c}
              type="button"
              title={`切换颜色：${ZONE_TONES[c].label}`}
              onClick={(e) => {
                e.stopPropagation();
                act.updateZone(zone.id, { color: c });
              }}
              className={`size-3.5 rounded-full border transition-transform hover:scale-115 ${
                zone.color === c ? "ring-2 ring-[#6965db] ring-offset-1" : "border-black/15"
              }`}
              style={{ background: ZONE_TONES[c].stroke }}
            />
          ))}
          {count > 0 && (
            <>
              <span className="mx-0.5 h-3.5 w-px bg-[#e9ecef]" />
              <button
                type="button"
                title="整理框内会话"
                onClick={(e) => {
                  e.stopPropagation();
                  act.tidyZone(zone.id);
                }}
                className="motion-colors flex size-5 items-center justify-center rounded text-ink-3 hover:bg-[#f1f0ff] hover:text-[#6965db]"
              >
                <LayoutGrid size={12} />
              </button>
              <button
                type="button"
                title="@ 提及框内全部会话"
                onClick={(e) => {
                  e.stopPropagation();
                  act.mentionZone(zone.id);
                }}
                className="motion-colors flex size-5 items-center justify-center rounded text-ink-3 hover:bg-[#f1f0ff] hover:text-[#6965db]"
              >
                <AtSign size={12} />
              </button>
            </>
          )}
          <span className="mx-0.5 h-3.5 w-px bg-[#e9ecef]" />
          <button
            type="button"
            title="删除分区框（保留里面的会话）"
            onClick={(e) => {
              e.stopPropagation();
              act.deleteZone(zone.id);
            }}
            className="motion-colors flex size-5 items-center justify-center rounded text-ink-4 hover:bg-[#fff5f5] hover:text-[#e03131]"
          >
            <X size={12} />
          </button>
        </div>
      )}

      {selected && <SelectionBox pad={6} />}
    </div>
  );
});

export const NoteCard = memo(function NoteCard({ data, width, height, selected }: NodeProps<NoteNode>) {
  const act = useActions();
  const { note, autoEdit } = data;
  const tone = NOTE_TONES[note.color] ?? NOTE_TONES.yellow;
  const w = width ?? note.w ?? NOTE_DEFAULT_W;
  const h = height ?? note.h ?? NOTE_DEFAULT_H;

  const [editing, setEditing] = useState(!!autoEdit);
  const [draft, setDraft] = useState(note.text);
  const taRef = useRef<HTMLTextAreaElement>(null);
  // 同分区改名：一次编辑只定稿一次，Esc 之后的失焦不提交。
  const settled = useRef(false);

  useEffect(() => {
    setDraft(note.text);
  }, [note.text]);

  useEffect(() => {
    if (autoEdit) setEditing(true);
  }, [autoEdit]);

  useEffect(() => {
    if (!editing) return;
    settled.current = false;
    const t = window.setTimeout(() => {
      taRef.current?.focus();
      const len = taRef.current?.value.length ?? 0;
      taRef.current?.setSelectionRange(len, len);
    }, 20);
    return () => window.clearTimeout(t);
  }, [editing]);

  const commitText = () => {
    if (settled.current) return;
    settled.current = true;
    setEditing(false);
    if (draft !== note.text) act.updateNote(note.id, { text: draft });
  };

  const tilt = editing || selected ? 0 : ((seedOf(note.id) % 32) - 16) / 10;

  return (
    <div
      onDoubleClick={(e) => {
        e.stopPropagation();
        setEditing(true);
      }}
      className="group/note relative flex flex-col rounded-[8px] p-3 shadow-[0_8px_22px_rgba(0,0,0,0.08)] transition-transform duration-200 [transform:rotate(var(--sw-tilt))] hover:[transform:rotate(0deg)]"
      style={{ width: w, height: h, background: tone.bg, "--sw-tilt": `${tilt}deg` } as CSSProperties}
    >
      {/* 顶部正中：半透明手绘和纸胶带装饰 */}
      <svg aria-hidden width={48} height={14} viewBox="0 0 48 14" className="pointer-events-none absolute -top-[7px] left-1/2 -translate-x-1/2 opacity-85">
        <path d="M 2 3 L 46 1 L 44 12 L 4 13 Z" fill={withAlpha(tone.fold, "cc")} stroke={ex("#1e1e1e22")} strokeWidth={0.9} />
      </svg>

      <NodeResizer
        minWidth={NOTE_MIN_W}
        minHeight={NOTE_MIN_H}
        color={PRIMARY}
        handleClassName="sw-resize-handle"
        lineClassName="sw-resize-line"
        onResizeEnd={(_e, p) => act.updateNote(note.id, { x: Math.round(p.x), y: Math.round(p.y), w: Math.round(p.width), h: Math.round(p.height) })}
      />

      <RoughShape
        width={w}
        height={h}
        seed={seedOf(`note:${note.id}`)}
        stroke={selected ? PRIMARY : tone.stroke}
        strokeWidth={STROKE.branch}
        roughness={ROUGHNESS.branch}
        radius={8}
        drawKey={`note:${note.id}`}
      />

      {/* Excalidraw 便签右上角折角 */}
      <svg aria-hidden width={16} height={16} viewBox="0 0 16 16" className="pointer-events-none absolute right-0 top-0">
        <path d="M 0 0 L 16 16 L 0 16 Z" fill={tone.fold} />
        <path d="M 0 0 L 0 16 L 16 16" fill="none" stroke={selected ? PRIMARY : tone.stroke} strokeWidth={1.1} strokeLinejoin="round" />
      </svg>

      {/* 顶部微操条（悬停或选中） */}
      <div
        className={`nodrag nopan absolute -top-[30px] right-0 flex items-center gap-1 rounded-[9px] bg-white px-1.5 py-1 shadow-sm transition-opacity sw-island ${
          selected ? "opacity-100" : "opacity-0 group-hover/note:opacity-100"
        }`}
      >
        {NOTE_COLORS.map((c) => (
          <button
            key={c}
            type="button"
            title={`切换便签色：${NOTE_TONES[c].label}`}
            onClick={(e) => {
              e.stopPropagation();
              act.updateNote(note.id, { color: c });
            }}
            className={`size-3.5 rounded-full border transition-transform hover:scale-115 ${
              note.color === c ? "ring-2 ring-[#6965db] ring-offset-1" : "border-black/15"
            }`}
            style={{ background: NOTE_TONES[c].fold }}
          />
        ))}
        {note.text.trim() && (
          <>
            <span className="mx-0.5 h-3.5 w-px bg-[#e9ecef]" />
            <button
              type="button"
              title="将便签内容填入底部输入框"
              onClick={(e) => {
                e.stopPropagation();
                act.insertNoteText(note.text.trim());
              }}
              className="motion-colors flex size-5 items-center justify-center rounded text-ink-3 hover:bg-[#f1f0ff] hover:text-[#6965db]"
            >
              <CornerDownLeft size={12} />
            </button>
          </>
        )}
        <span className="mx-0.5 h-3.5 w-px bg-[#e9ecef]" />
        <button
          type="button"
          title="删除便签（⌘Z 可撤销）"
          onClick={(e) => {
            e.stopPropagation();
            act.deleteNote(note.id);
          }}
          className="motion-colors flex size-5 items-center justify-center rounded text-ink-4 hover:bg-[#fff5f5] hover:text-[#e03131]"
        >
          <X size={12} />
        </button>
      </div>

      {/* 便签正文（手写体） */}
      <div className="relative min-h-0 flex-1 pr-2">
        {editing ? (
          <textarea
            ref={taRef}
            value={draft}
            placeholder="写下你的想法、任务备忘或提示词…"
            onChange={(e) => setDraft(e.target.value)}
            onBlur={commitText}
            onKeyDown={(e) => {
              e.stopPropagation();
              if (imeComposing(e)) return;
              if (e.key === "Escape") {
                settled.current = true;
                setDraft(note.text);
                setEditing(false);
              } else if ((e.metaKey || e.ctrlKey) && e.key === "Enter") {
                commitText();
              }
            }}
            className={`nodrag nopan nowheel sw-hand size-full resize-none bg-transparent text-[15px] leading-[1.4] text-ink outline-none placeholder:text-ink-4/70`}
          />
        ) : (
          <div className="sw-hand size-full overflow-y-auto whitespace-pre-wrap break-words text-[15px] leading-[1.4] text-ink [scrollbar-width:none]">
            {note.text ? note.text : <span className={TYPE.handMeta}>双击写便签…</span>}
          </div>
        )}
      </div>

      {selected && <SelectionBox pad={6} />}
    </div>
  );
});
