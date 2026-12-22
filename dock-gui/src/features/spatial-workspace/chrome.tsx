// 画布上浮着的零件（Excalidraw 的「岛」）：左上标题 + 统计，顶部居中工具栏，右上主机栏，
// 左下缩放 + 撤销，右下帮助，底部输入框上面的快捷提及。都是白底小圆角 + 一圈很淡的影子。

import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { useReactFlow, useViewportStore } from "@xyflow/react";
import {
  AtSign,
  ChevronDown,
  CircleHelp,
  CornerDownLeft,
  Crosshair,
  Frame,
  Hand,
  LayoutGrid,
  Map as MapIcon,
  MousePointer2,
  Plus,
  PlugZap,
  Redo2,
  Scan,
  Search,
  Send,
  SquarePlus,
  StickyNote,
  Trash2,
  Undo2,
  X,
} from "lucide-react";
import type { SessionSummary } from "../../model";
import { basename } from "../../dock/store";
import { IconButton, TrafficLights } from "../../components/chrome";
import type { Host } from "./hosts";
import { hostLabel, mention, ZOOM_MAX, ZOOM_MIN } from "./layout";
import { FAR_ZOOM, hostColor, statusColor, TONES } from "./nodes";
import { RoughUnderline, seedOf } from "./rough";
import { TYPE, ex } from "./theme";
import type { CardStatus } from "./hosts";
import { imeComposing } from "../../dock/ime";

export const ISLAND = "sw-island pointer-events-auto flex items-center rounded-[10px] bg-white";

export type Tool = "select" | "hand" | "zone" | "note";
export type Filter = "all" | "running" | "waiting";

function ToolBtn({
  active,
  title,
  hint,
  onClick,
  children,
  disabled,
}: {
  active?: boolean;
  title: string;
  hint?: string;
  onClick: () => void;
  children: ReactNode;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      title={title}
      disabled={disabled}
      onClick={onClick}
      className={`motion-colors relative flex size-9 items-center justify-center rounded-[8px] disabled:opacity-35 ${
        active ? "bg-[#e0dfff] text-[#030064]" : "text-[#1b1b1f] hover:bg-[#f1f0ff]"
      }`}
    >
      {children}
      {hint && <span className="absolute bottom-[2px] right-[4px] text-[10px] leading-none text-[#b0b0b8]">{hint}</span>}
    </button>
  );
}

const Sep = () => <span className="mx-1 h-6 w-px bg-[#e9ecef]" />;

// ---- 左上：标题 + 统计 ----

export function TitleBlock({
  hosts,
  running,
  waiting,
  onConnect,
  onNewChat,
  onJumpWaiting,
}: {
  hosts: Host[];
  running: number;
  waiting: number;
  onConnect: (id: string) => void;
  onNewChat: (id: string) => void;
  onJumpWaiting: () => void;
}) {
  return (
    <div className="pointer-events-auto flex flex-col">
      <span className={TYPE.handTitle} data-sw-title data-tauri-drag-region>
        Spatial Workspace
      </span>
      <RoughUnderline width={214} seed={seedOf("title")} />
      {/* 统计 + 主机写在标题下面一行：点主机在那台开新对话，没连上的点了连接；点「等你」跳到下一个待处理。 */}
      <span className="mt-1 flex items-center gap-1.5 text-[13px] text-ink-3">
        <span className={`size-2 rounded-full ${running ? "animate-pulse" : ""}`} style={{ background: running ? TONES.running.stroke : ex("#adb5bd") }} />
        {running} 个在跑
        {waiting > 0 && (
          <button
            type="button"
            title="飞到下一个等你处理的会话（W）"
            onClick={onJumpWaiting}
            className="motion-colors flex items-center gap-1 rounded px-1 font-medium text-[#b45309] hover:bg-[#fff3bf]"
          >
            · {waiting} 个等你
          </button>
        )}
        <span className="text-ink-5">·</span>
        {hosts.map((h) => (
          <button
            key={h.id}
            type="button"
            title={h.connected ? `在 ${h.name} 上开新对话${h.where ? `（${h.where}）` : ""}` : `连接 ${h.name}${h.where ? `（${h.where}）` : ""}`}
            onClick={() => (h.connected ? onNewChat(h.id) : onConnect(h.id))}
            className="motion-colors flex items-center gap-0.5 rounded px-1 hover:bg-[#f1f0ff]"
          >
            <span className="sw-hand text-[14px] leading-none" style={{ color: h.connected ? hostColor(h.id) : ex("#adb5bd") }}>
              @{hostLabel(h.id, h.name)}
            </span>
            {!h.connected && <PlugZap size={11} className="text-[#6965db]" />}
          </button>
        ))}
      </span>
    </div>
  );
}

/** 顶栏那一行：红绿灯 + 标题，整条能拖窗口。 */
export function TopLeft({ children }: { children: ReactNode }) {
  return (
    <div data-sw-chrome className="pointer-events-none absolute left-0 top-0 z-10 flex items-start gap-3 pl-5 pt-[10px]" data-tauri-drag-region>
      <div className="pointer-events-auto pt-[2px]">
        <TrafficLights />
      </div>
      {children}
    </div>
  );
}

// ---- 顶部居中：工具栏 ----

export function Toolbar({
  tool,
  onTool,
  filter,
  onFilter,
  counts,
  selectedCount,
  onNewChat,
  onPick,
  onSearch,
  onTidy,
  onJumpWaiting,
  minimap,
  onMinimap,
  filters,
}: {
  tool: Tool;
  onTool: (t: Tool) => void;
  filter: Filter;
  onFilter: (f: Filter) => void;
  counts: { running: number; waiting: number };
  selectedCount: number;
  onNewChat: () => void;
  onPick: () => void;
  onSearch: () => void;
  onTidy: () => void;
  onJumpWaiting: () => void;
  minimap: boolean;
  onMinimap: () => void;
  /** 画布太窄时不放筛选那三个（side.ts 的 `chromeFit`）。 */
  filters: boolean;
}) {
  const chip = (f: Filter, label: string, n: number | null, color?: string) => (
    <button
      type="button"
      onClick={() => onFilter(filter === f ? "all" : f)}
      title={f === "all" ? "显示全部" : `只突出${label}的（其余淡掉）`}
      className={`motion-colors flex h-9 items-center gap-1.5 rounded-[8px] px-2.5 text-[13.5px] ${
        filter === f ? "bg-[#e0dfff] font-medium text-[#030064]" : "text-ink-2 hover:bg-[#f1f0ff]"
      }`}
    >
      {color && <span className="size-2 rounded-full" style={{ background: color }} />}
      {label}
      {n !== null && n > 0 && <span className="tabular-nums text-ink-4">{n}</span>}
    </button>
  );
  return (
    <div className={`${ISLAND} gap-0.5 p-1`}>
      <ToolBtn active={tool === "select"} title="选择 · 拖卡片 / ⇧拖框选（V）" hint="V" onClick={() => onTool("select")}>
        <MousePointer2 size={16} />
      </ToolBtn>
      <ToolBtn active={tool === "hand"} title="抓手 · 拖画布（H，或按住空格）" hint="H" onClick={() => onTool("hand")}>
        <Hand size={16} />
      </ToolBtn>
      <ToolBtn active={tool === "zone"} title="画分区框（F）：在画布上拖出框或单击放置" hint="F" onClick={() => onTool(tool === "zone" ? "select" : "zone")}>
        <Frame size={16} />
      </ToolBtn>
      <ToolBtn active={tool === "note"} title="贴便签（T）：在画布上拖出或单击贴一张便签" hint="T" onClick={() => onTool(tool === "note" ? "select" : "note")}>
        <StickyNote size={16} />
      </ToolBtn>
      <Sep />
      {filters && (
        <>
          {chip("all", "全部", null)}
          {chip("running", "在跑", counts.running, TONES.running.stroke)}
          {chip("waiting", "等你", counts.waiting, TONES.waiting.stroke)}
        </>
      )}
      {counts.waiting > 0 && (
        <ToolBtn title="定位到下一个等你处理的会话（W）" hint="W" onClick={onJumpWaiting}>
          <Crosshair size={15} className="text-[#f08c00]" />
        </ToolBtn>
      )}
      <Sep />
      <ToolBtn title="空间搜索（⌘K）：搜画布上的会话、分区、便签、待办" onClick={onSearch}>
        <Search size={15} />
      </ToolBtn>
      <ToolBtn title="新对话（N）：底部输入框换成新对话" hint="N" onClick={onNewChat}>
        <Plus size={17} />
      </ToolBtn>
      <ToolBtn title="放入会话：把已有的会话摆到空间里" onClick={onPick}>
        <SquarePlus size={16} />
      </ToolBtn>
      <ToolBtn title={selectedCount >= 2 ? `整理选中的 ${selectedCount} 张卡片（⌘Z 能撤销）` : "整理画布与分叉位置（⌘Z 能撤销）"} onClick={onTidy}>
        <LayoutGrid size={16} />
      </ToolBtn>
      <ToolBtn active={minimap} title="小地图（M）" hint="M" onClick={onMinimap}>
        <MapIcon size={16} />
      </ToolBtn>
    </div>
  );
}

// ---- 左下：缩放 + 撤销 ----

/** 滑杆位置 0..1 ↔ 缩放：按对数走，小比例那头也调得细。 */
const toZoom = (t: number) => ZOOM_MIN * Math.pow(ZOOM_MAX / ZOOM_MIN, t);
const toSlider = (z: number) => Math.log(z / ZOOM_MIN) / Math.log(ZOOM_MAX / ZOOM_MIN);

/**
 * 左下的缩放：一条滑杆（拖着连续缩放，按画面中心）+ 百分比（点了回 100%）+ 全景。
 * 滑杆上 15% 那一格是「只剩字」的分界。画布窄了先收起滑杆，另外两个留着。
 */
export function ZoomIsland({ onFit, slider }: { onFit: () => void; slider: boolean }) {
  const flow = useReactFlow();
  const z = useViewportStore((s) => s.transform[2]);
  const pct = Math.round(z * 100);
  const t = Math.max(0, Math.min(1, toSlider(z)));
  const farAt = toSlider(FAR_ZOOM);
  return (
    <div className={`${ISLAND} gap-1 py-0.5 pr-0.5 ${slider ? "pl-3" : "pl-0.5"}`}>
      {slider && (
        <div className="relative flex h-9 w-[132px] items-center">
          <span className="absolute inset-x-0 h-[3px] rounded-full bg-[#e9ecef]" />
          <span className="absolute left-0 h-[3px] rounded-full bg-[#6965db]" style={{ width: `${t * 100}%` }} />
          <span
            title="缩到这以下只显示文字"
            className="absolute h-2 w-px bg-[#adb5bd]"
            style={{ left: `${farAt * 100}%` }}
          />
          <input
            type="range"
            aria-label="缩放"
            min={0}
            max={1000}
            value={Math.round(t * 1000)}
            onChange={(e) => void flow.zoomTo(toZoom(Number(e.target.value) / 1000))}
            className="sw-zoom-slider relative w-full"
          />
        </div>
      )}
      <button
        type="button"
        title="回到 100%（⌘0）"
        onClick={() => void flow.zoomTo(1, { duration: 200 })}
        className="motion-colors h-9 w-11 rounded-[8px] text-center text-[13.5px] tabular-nums text-ink-2 hover:bg-[#f1f0ff]"
      >
        {pct}%
      </button>
      <ToolBtn title="全景：全部放进视野（⇧1）" onClick={onFit}>
        <Scan size={15} />
      </ToolBtn>
    </div>
  );
}

export function HistoryIsland({ canUndo, canRedo, onUndo, onRedo }: { canUndo: boolean; canRedo: boolean; onUndo: () => void; onRedo: () => void }) {
  return (
    <div className={`${ISLAND} p-0.5`}>
      <ToolBtn title="撤销摆放（⌘Z）" disabled={!canUndo} onClick={onUndo}>
        <Undo2 size={15} />
      </ToolBtn>
      <ToolBtn title="重做（⇧⌘Z）" disabled={!canRedo} onClick={onRedo}>
        <Redo2 size={15} />
      </ToolBtn>
    </div>
  );
}

// ---- 右下：帮助 ----

const KEYS: [string, string][] = [
  ["点会话", "选中，直接打字就发给它"],
  ["点空白", "取消选中（输入框还是发给它）"],
  ["双击会话", "打开 1D 聊天"],
  ["⇧ 拖 / ⇧ 点", "框选 / 多选节点（可一起拖动）"],
  ["W", "飞到下一个等你处理的会话"],
  ["⌘K", "快速搜索并飞跃到画布内容"],
  ["⌘.", "收起 / 展开底部输入区（纯观战）"],
  ["F / T", "切到分区框 / 便签工具（拖出或点放）"],
  ["Delete / ⌫", "删除选中的分区框或便签"],
  ["连线上的 − / +", "折叠 / 展开浏览器、桌面、MCP 卡"],
  ["Esc", "退回 2D / 离开输入框 / 再按取消目标"],
  ["V / H", "选择 / 抓手"],
  ["两指滑动", "平移画布（触摸板 / 滚轮）"],
  ["两指捏合 / ⌘ 滚轮", "缩放"],
  ["按住空格", "临时拖画布（输入框空着时也行）"],
  ["N", "新对话"],
  ["⇧1", "全景（之后来新会话也自动放进视野）"],
  ["⌘+ / ⌘- / ⌘0", "放大 / 缩小 / 100%（左下也能拖滑杆）"],
  ["⌘Z / ⇧⌘Z", "撤销 / 重做摆放与标注"],
  ["M", "小地图"],
  ["?", "这张表"],
];

/** 右上角的「?」：和经典界面的侧边面板按钮同一个尺寸、同一个位置；快捷键表往下弹。 */
export function HelpButton({ open, onToggle }: { open: boolean; onToggle: () => void }) {
  return (
    <div className="relative">
      <IconButton icon={CircleHelp} label="快捷键（?）" size={15} onClick={onToggle} className={`size-7 ${open ? "bg-[#e0dfff]! text-[#030064]!" : ""}`} />
      {open && (
        <div className="sw-island thin-scroll enter-fade absolute right-0 top-9 max-h-[calc(100vh-72px)] w-[380px] overflow-y-auto rounded-[12px] bg-white p-3">
          <div className="sw-hand mb-2 text-[18px] text-[#1e1e1e]">快捷键</div>
          <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 text-[13px]">
            {KEYS.map(([k, v]) => (
              <div key={k} className="contents">
                <dt className="font-mono text-[12.5px] text-[#4a47b1]">{k}</dt>
                <dd className="text-ink-2">{v}</dd>
              </div>
            ))}
          </dl>
        </div>
      )}
    </div>
  );
}

// ---- 输入框上面：快捷提及 ----

export interface MentionTarget {
  host: string;
  sessionId: string;
  title: string;
  status: CardStatus;
}

/**
 * 「快捷提及：@本机 @vps @本机:s1 …」：点主机 = 在那台开新对话，点会话 = 往输入框里插一个提及
 * （高亮，发送时发给那个会话，不切主机）。⇧点卡片选中的目标高亮；会话按「等你 > 在跑 > 其余」排，最多露 6 个。
 */
export function MentionBar({
  hosts,
  sessions,
  target,
  newChatHost,
  onHost,
  onSession,
  onFocus,
  onClear,
  onCollapseHud,
}: {
  hosts: Host[];
  sessions: MentionTarget[];
  target: { host: string; id: string } | null;
  /** 没有目标时，新对话在哪台。 */
  newChatHost: string;
  onHost: (id: string) => void;
  /** 往输入框里插这个会话的提及。 */
  onSession: (host: string, id: string) => void;
  /** 定位到画布上的这个会话。 */
  onFocus?: (host: string, id: string) => void;
  onClear: () => void;
  /** 收起底部输入框（纯观战模式）。 */
  onCollapseHud?: () => void;
}) {
  const order: Record<CardStatus, number> = { waiting: 0, running: 1, failed: 2, done: 3, idle: 4 };
  const shown = [...sessions].sort((a, b) => order[a.status] - order[b.status]).slice(0, 6);
  const name = (id: string) => hosts.find((h) => h.id === id)?.name ?? id;
  const pill = (active: boolean) =>
    `motion-colors flex h-6 shrink-0 items-center gap-1 rounded-full border px-2 text-[13px] ${
      active ? "border-[#6965db] bg-[#e0dfff] text-[#030064]" : "border-transparent bg-white/80 hover:border-[#d0bfff]"
    }`;
  return (
    <div className="pointer-events-auto mx-4 mb-1.5 flex min-w-0 items-center gap-1 text-[13px] text-ink-4">
      {/* 放不下就横着滚；收起钮在滚动区外面，一直点得到。 */}
      <div className="flex min-w-0 flex-1 items-center gap-1 overflow-x-auto [scrollbar-width:none]">
        <span className="shrink-0 pr-0.5">提及</span>
        {hosts
          .filter((h) => h.connected)
          .map((h) => (
            <button key={h.id} type="button" title={`在 ${h.name} 上开新对话`} onClick={() => onHost(h.id)} className={pill(!target && newChatHost === h.id)}>
              <span className="sw-hand text-[14px] leading-none" style={{ color: hostColor(h.id) }}>
                @{hostLabel(h.id, h.name)}
              </span>
            </button>
          ))}
        {shown.length > 0 && <span className="mx-0.5 h-3.5 w-px shrink-0 bg-[#dee2e6]" />}
        {shown.map((s) => {
          const active = !!target && target.host === s.host && target.id === s.sessionId;
          return (
            <button
              key={`${s.host}/${s.sessionId}`}
              type="button"
              title={`提及「${s.title || "新对话"}」· ⌥+点居中定位`}
              onMouseDown={(e) => e.preventDefault()}
              onClick={(e) => {
                if (e.altKey && onFocus) onFocus(s.host, s.sessionId);
                else onSession(s.host, s.sessionId);
              }}
              className={pill(active)}
            >
              <span
                role="button"
                title="飞到画布上的位置"
                onClick={(e) => {
                  if (!onFocus) return;
                  e.stopPropagation();
                  onFocus(s.host, s.sessionId);
                }}
                className="size-2 shrink-0 rounded-full transition-transform hover:scale-125"
                style={{ background: statusColor(s.status) }}
              />
              <span className="sw-hand text-[14px] leading-none" style={{ color: hostColor(s.host) }}>
                {mention(s.host, name(s.host), s.sessionId)}
              </span>
              <span className="max-w-[110px] truncate text-ink-3">{s.title || "新对话"}</span>
              {active && (
                <span
                  role="button"
                  title="取消目标"
                  onClick={(e) => {
                    e.stopPropagation();
                    onClear();
                  }}
                  className="text-[#4a47b1]"
                >
                  <X size={11} />
                </span>
              )}
            </button>
          );
        })}
      </div>
      {onCollapseHud && (
        <button
          type="button"
          title="收起底部输入区（⌘.）"
          onClick={onCollapseHud}
          className="motion-colors flex size-6 shrink-0 items-center justify-center rounded-full bg-white/80 text-ink-4 hover:bg-[#f1f0ff] hover:text-[#6965db]"
        >
          <ChevronDown size={13} />
        </button>
      )}
    </div>
  );
}

// ---- 放入会话 ----

/** 各台主机上还没放进空间的会话：搜标题 / 项目，点了放进来。 */
export function SessionPicker({
  hosts,
  onCanvas,
  onPick,
  onClose,
}: {
  hosts: Host[];
  onCanvas: (host: string, id: string) => boolean;
  onPick: (host: string, s: SessionSummary) => void;
  onClose: () => void;
}) {
  const [q, setQ] = useState("");
  const input = useRef<HTMLInputElement>(null);
  useEffect(() => input.current?.focus(), []);
  const groups = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return hosts
      .filter((h) => h.app)
      .map((h) => ({
        host: h,
        sessions: h
          .app!.sessions.filter((s) => !onCanvas(h.id, s.id))
          .filter((s) => !needle || `${s.title} ${basename(s.home)} ${s.preset}`.toLowerCase().includes(needle))
          .sort((a, b) => b.updatedAt - a.updatedAt)
          .slice(0, 30),
      }))
      .filter((g) => g.sessions.length > 0);
  }, [hosts, q, onCanvas]);
  return (
    <div className="sw-island enter-fade pointer-events-auto flex max-h-[420px] w-[380px] flex-col overflow-hidden rounded-[12px] bg-white">
      <div className="flex items-center gap-2 border-b border-[#f1f3f5] px-3 py-2">
        <Search size={14} className="text-ink-4" />
        <input
          ref={input}
          value={q}
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              onClose();
            }
          }}
          placeholder="搜会话，放进空间"
          className="min-w-0 flex-1 bg-transparent text-[14px] outline-none placeholder:text-ink-4"
        />
        <button type="button" onClick={onClose} className="motion-colors flex size-6 items-center justify-center rounded text-ink-4 hover:bg-hover">
          <X size={13} />
        </button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto py-1">
        {groups.length === 0 && <div className="px-3 py-6 text-center text-[13.5px] text-ink-4">没有别的会话了</div>}
        {groups.map((g) => (
          <div key={g.host.id}>
            <div className="sw-hand px-3 pb-0.5 pt-2 text-[14px]" style={{ color: hostColor(g.host.id) }}>
              @{hostLabel(g.host.id, g.host.name)}
            </div>
            {g.sessions.map((s) => (
              <button
                key={s.id}
                type="button"
                onClick={() => onPick(g.host.id, s)}
                className="motion-colors flex w-full min-w-0 items-center gap-2 px-3 py-1.5 text-left hover:bg-[#f1f0ff]"
              >
                <span className="min-w-0 flex-1 truncate text-[14px] text-ink">{s.title || "新对话"}</span>
                <span className="shrink-0 truncate text-[12.5px] text-ink-4">{basename(s.home) || "日常聊天"}</span>
              </button>
            ))}
          </div>
        ))}
      </div>
    </div>
  );
}

// ---- 多选批量操作栏 ----

export function SelectionBar({
  count,
  onTidy,
  onWrapZone,
  onMentionAll,
  onHideAll,
  onClear,
  low,
}: {
  count: number;
  /** 工具栏在标题下面那一行：跟着往下挪。 */
  low: boolean;
  onTidy: () => void;
  onWrapZone: () => void;
  onMentionAll: () => void;
  onHideAll: () => void;
  onClear: () => void;
}) {
  if (count < 2) return null;
  const btn = "motion-colors flex h-7 items-center gap-1 rounded-[7px] px-2 text-[13px] text-ink-2 hover:bg-[#f1f0ff] hover:text-[#4a47b1]";
  return (
    <div data-sw-chrome className={`pointer-events-none absolute inset-x-0 z-10 flex justify-center ${low ? "top-[126px]" : "top-[58px]"}`}>
      <div className={`${ISLAND} enter-fade gap-1 px-2 py-1`}>
        <span className="sw-hand px-1.5 text-[15px] text-[#6965db]">已选 {count} 个会话</span>
        <Sep />
        <button type="button" onClick={onTidy} className={btn} title="整理选中卡片（⌘Z 可撤销）">
          <LayoutGrid size={13} />
          整理选中
        </button>
        <button type="button" onClick={onWrapZone} className={btn} title="用一个分区框圈住选中的会话">
          <Frame size={13} />
          框进新分区
        </button>
        <button type="button" onClick={onMentionAll} className={btn} title="将选中会话全部 @ 提及插入输入框">
          <AtSign size={13} />
          @全部
        </button>
        <button type="button" onClick={onHideAll} className="motion-colors flex h-7 items-center gap-1 rounded-[7px] px-2 text-[13px] text-ink-3 hover:bg-[#fff5f5] hover:text-[#c92a2a]" title="批量移出画布（⌘Z 可撤销）">
          <Trash2 size={13} />
          移出
        </button>
        <button type="button" onClick={onClear} title="取消选择（Esc）" className="motion-colors flex size-6 items-center justify-center rounded-[6px] text-ink-4 hover:bg-[#f1f0ff]">
          <X size={12} />
        </button>
      </div>
    </div>
  );
}

// ---- 屏幕边缘「等你处理」方向指示器 ----

export interface OffscreenWaiting {
  host: string;
  sessionId: string;
  mention: string;
  title: string;
  dir: "left" | "right" | "top" | "bottom";
  /** 沿边缘的百分比位置（16..84）。 */
  pct: number;
}

const DIR_ARROW: Record<OffscreenWaiting["dir"], string> = { left: "←", right: "→", top: "↑", bottom: "↓" };

export function OffscreenWaitingBar({
  items,
  onJump,
}: {
  items: OffscreenWaiting[];
  onJump: (host: string, sessionId: string) => void;
}) {
  if (items.length === 0) return null;
  return (
    <div data-sw-chrome className="pointer-events-none absolute inset-0 z-[12] overflow-hidden">
      {items.slice(0, 6).map((it) => {
        const pos =
          it.dir === "left"
            ? { left: 14, top: `${it.pct}%`, transform: "translateY(-50%)" }
            : it.dir === "right"
              ? { right: 14, top: `${it.pct}%`, transform: "translateY(-50%)" }
              : it.dir === "top"
                ? { top: 64, left: `${it.pct}%`, transform: "translateX(-50%)" }
                : { bottom: 96, left: `${it.pct}%`, transform: "translateX(-50%)" };
        return (
          <button
            key={`${it.host}/${it.sessionId}`}
            type="button"
            title={`「${it.title || "新对话"}」在视野外等你处理，点击飞过去`}
            onClick={() => onJump(it.host, it.sessionId)}
            style={{ ...pos, background: TONES.waiting.pill, borderColor: TONES.waiting.stroke, color: TONES.waiting.text }}
            className="sw-island enter-fade pointer-events-auto absolute flex items-center gap-1.5 rounded-full border px-2.5 py-1 text-[13px] font-medium shadow-sm transition-transform hover:scale-105"
          >
            <span className="size-1.5 animate-pulse rounded-full" style={{ background: TONES.waiting.stroke }} />
            <span className="font-mono text-[12px]">{DIR_ARROW[it.dir]}</span>
            <span className="sw-hand text-[14px] leading-none">{it.mention}</span>
            <span className="max-w-[110px] truncate">{it.title || "等你处理"}</span>
          </button>
        );
      })}
    </div>
  );
}

// ---- 空间快速搜索（⌘K）：搜画布上的会话、分区、便签、待办，回车飞过去 ----

export interface SpaceSearchEntry {
  nodeId: string;
  kind: "session" | "zone" | "note" | "todo";
  badge: string;
  title: string;
  subtitle: string;
  color: string;
  host?: string;
  sessionId?: string;
}

export function SpaceSearch({
  entries,
  onPick,
  onClose,
}: {
  entries: SpaceSearchEntry[];
  onPick: (entry: SpaceSearchEntry) => void;
  onClose: () => void;
}) {
  const [q, setQ] = useState("");
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  useEffect(() => inputRef.current?.focus(), []);

  const hits = useMemo(() => {
    const needle = q.trim().toLowerCase();
    const list = needle
      ? entries.filter((e) => `${e.badge} ${e.title} ${e.subtitle}`.toLowerCase().includes(needle))
      : entries;
    return list.slice(0, 24);
  }, [entries, q]);

  useEffect(() => {
    setActive(0);
  }, [q]);

  const pick = (e: SpaceSearchEntry | undefined) => {
    if (!e) return;
    onPick(e);
    onClose();
  };

  return (
    <div
      className="pointer-events-auto fixed inset-0 z-40 flex items-start justify-center bg-black/10 pt-[14vh]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div className="sw-island enter-fade flex max-h-[420px] w-[440px] max-w-[92vw] flex-col overflow-hidden rounded-[12px] bg-white">
        <div className="flex items-center gap-2 border-b border-[#f1f3f5] px-3 py-2.5">
          <Search size={14} className="text-[#6965db]" />
          <input
            ref={inputRef}
            value={q}
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              // 输入法组字时的回车 / 方向键 / Esc 归输入法（确认候选词不是「跳过去」）。
              if (imeComposing(e)) return;
              if (e.key === "Escape") {
                e.preventDefault();
                onClose();
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setActive((i) => (hits.length ? (i + 1) % hits.length : 0));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setActive((i) => (hits.length ? (i - 1 + hits.length) % hits.length : 0));
              } else if (e.key === "Enter") {
                e.preventDefault();
                pick(hits[active]);
              }
            }}
            placeholder="搜画布上的会话、@短名、分区、便签或 TODO…"
            className="min-w-0 flex-1 bg-transparent text-[14px] outline-none placeholder:text-ink-4"
          />
          <kbd className="rounded border border-[#dee2e6] px-1.5 py-0.5 font-mono text-[11px] text-ink-4">Esc</kbd>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto py-1">
          {hits.length === 0 && <div className="px-3 py-6 text-center text-[13.5px] text-ink-4">画布上没有匹配的内容</div>}
          {hits.map((it, idx) => (
            <button
              key={it.nodeId + ":" + idx}
              type="button"
              onMouseEnter={() => setActive(idx)}
              onClick={() => pick(it)}
              className={`motion-colors flex w-full min-w-0 items-center gap-2 px-3 py-2 text-left ${
                idx === active ? "bg-[#e0dfff]/75" : "hover:bg-[#f1f0ff]"
              }`}
            >
              <span className="sw-hand shrink-0 rounded px-1.5 py-0.5 text-[13px] leading-none" style={{ color: it.color, background: "#f8f9fa" }}>
                {it.badge}
              </span>
              <span className="min-w-0 flex-1 truncate text-[14px] font-medium text-ink">{it.title}</span>
              {it.subtitle && <span className="max-w-[140px] shrink-0 truncate text-[12.5px] text-ink-4">{it.subtitle}</span>}
            </button>
          ))}
        </div>
      </div>
    </div>
  );
}

// ---- 拉线传话菜单：拖线从 A 连向 B 后弹出 ----

export interface WireTransfer {
  fromHost: string;
  fromId: string;
  fromMention: string;
  toHost: string;
  toId: string;
  toMention: string;
  toTitle: string;
  /** 屏幕位置（容器相对坐标）。 */
  x: number;
  y: number;
  summary: string | null;
}

export function WireMenu({
  wire,
  onSendSummary,
  onFillPrompt,
  onMentionOnly,
  onClose,
}: {
  wire: WireTransfer;
  onSendSummary: () => void;
  onFillPrompt: () => void;
  onMentionOnly: () => void;
  onClose: () => void;
}) {
  return (
    <div
      className="pointer-events-auto fixed inset-0 z-40"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        className="sw-island enter-fade absolute flex w-[260px] flex-col gap-1 rounded-[12px] bg-white p-2"
        style={{ left: Math.max(12, wire.x), top: Math.max(12, wire.y) }}
      >
        <div className="flex items-center justify-between border-b border-[#f1f3f5] px-1.5 pb-1.5">
          <span className="sw-hand text-[14px] text-ink">
            <span className="text-[#6965db]">{wire.fromMention}</span> → <span className="text-[#6965db]">{wire.toMention}</span>
          </span>
          <button type="button" onClick={onClose} className="rounded p-0.5 text-ink-4 hover:bg-[#f1f0ff]">
            <X size={12} />
          </button>
        </div>
        {wire.summary ? (
          <>
            <button
              type="button"
              onClick={() => {
                onSendSummary();
                onClose();
              }}
              className="motion-colors flex items-center gap-2 rounded-[8px] px-2 py-1.5 text-left text-[13.5px] font-medium text-ink hover:bg-[#e0dfff]"
            >
              <Send size={13} className="shrink-0 text-[#6965db]" />
              <span className="min-w-0 flex-1 truncate">直接把最新结论发给 {wire.toMention}</span>
            </button>
            <button
              type="button"
              onClick={() => {
                onFillPrompt();
                onClose();
              }}
              className="motion-colors flex items-center gap-2 rounded-[8px] px-2 py-1.5 text-left text-[13.5px] text-ink-2 hover:bg-[#f1f0ff]"
            >
              <CornerDownLeft size={13} className="shrink-0 text-ink-3" />
              <span>填入输入框编辑后再发</span>
            </button>
          </>
        ) : (
          <div className="px-2 py-1 text-[12.5px] text-ink-4">{wire.fromMention} 还没有可引用的回复</div>
        )}
        <button
          type="button"
          onClick={() => {
            onMentionOnly();
            onClose();
          }}
          className="motion-colors flex items-center gap-2 rounded-[8px] px-2 py-1.5 text-left text-[13.5px] text-ink-2 hover:bg-[#f1f0ff]"
        >
          <AtSign size={13} className="shrink-0 text-ink-3" />
          <span>仅插入 {wire.toMention} 提及</span>
        </button>
      </div>
    </div>
  );
}

