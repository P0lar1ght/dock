// 右侧那一栏的内容：上面一行标签，下面叠成一本书的面板（PanelStack）。
// 经典界面和 Spatial 共用这一份：谁的栏、多宽、开着哪些由外面定（panes.ts），这里只管画。
// 面板里调的是前台网关：Spatial 开别的主机上的会话的面板前先把前台切过去。

import { useState, type ReactNode } from "react";
import { PanelRight } from "lucide-react";
import type { SessionSummary } from "../model";
import { useSubagents } from "../dock/store";
import { panelFor } from "../features/registry";
import type { PathTarget } from "./markdown/pathLink";
import { BrowserPanel } from "./BrowserPanel";
import { DesktopPanel } from "./DesktopPanel";
import { ErrorBoundary } from "./ErrorBoundary";
import { FilesPanel } from "./FilesPanel";
import { PANELS, PanelControls, PanelGrip, openPanelWindow } from "./PanelChrome";
import { PanelStack } from "./PanelStack";
import { SideTabs, type SideTabMeta } from "./SideTabs";
import { SubagentPanel } from "./SubagentPanel";
import type { SidePanel } from "./ToolPanel";
import type { Panes } from "./panes";

/** 文件面板要打开的文件（`seq` 变了就开）。 */
export type FileTarget = PathTarget & { threadId: string; seq: number };
/** 子代理面板要看的子代理（`seq` 变了面板就切过去）。 */
export type SubagentSeek = { agentId: string | null; seq: number };

export function SidePanels({
  session,
  panes,
  onFront,
  onClose,
  fileTarget,
  onFileHandled,
  subagentTarget,
  finding,
  onFinding,
  sideToggle,
}: {
  /** 面板跟着哪个会话；`null` = 没选会话。 */
  session: SessionSummary | null;
  panes: Panes;
  /** 翻到（没开就打开）这一页。 */
  onFront: (kind: SidePanel) => void;
  onClose: (kind: SidePanel) => void;
  fileTarget: FileTarget | null;
  /** 文件已经打开：外面清掉，面板重挂时别把上一次点的又开一遍。 */
  onFileHandled: () => void;
  subagentTarget: SubagentSeek | null;
  /** 文件面板的快速打开（⌘P）开着没有。 */
  finding: boolean;
  onFinding: (on: boolean) => void;
  /** 标签行最右：模式开关 + 收起这一栏。 */
  sideToggle: ReactNode;
}) {
  /** 悬停在哪一页上（标签行和书页共用）：标签亮起、那一页翻开一半给看一眼。 */
  const [hovered, setHovered] = useState<SidePanel | null>(null);
  /** 正在拖出窗口的那一栏（描蓝 + 提示）。 */
  const [popping, setPopping] = useState<SidePanel | null>(null);
  const sessionId = session?.id ?? null;
  const subagents = useSubagents(sessionId);
  const subagentsRunning = subagents.order.filter((id) => subagents.byId[id].info.status === "running").length;
  const badge = (kind: SidePanel) => (kind === "subagents" ? subagentsRunning : 0);
  const active = panes.active ?? panes.kinds[panes.kinds.length - 1];
  if (!active) return null;

  /** 这一页能不能开成独立窗口：内置面板都能，功能面板要 Rust 侧认这种 kind（登记时说了 poppable）。 */
  const canPopOut = (kind: SidePanel) => !!sessionId && (PANELS.some((p) => p.kind === kind) || !!panelFor(kind)?.poppable);

  /** 面板本身 + 头栏的拖手（拖出窗口）。窗口动作在标签行。 */
  const body = (kind: SidePanel) => {
    const close = () => onClose(kind);
    const lead = sessionId && (
      <PanelGrip kind={kind} sessionId={sessionId} onDragging={(on) => setPopping(on ? kind : null)} onPopOut={close} />
    );
    if (kind === "browser") return <BrowserPanel sessionId={sessionId} onClose={close} lead={lead} controls={null} />;
    if (kind === "desktop") return <DesktopPanel sessionId={sessionId} onClose={close} lead={lead} controls={null} />;
    if (kind === "subagents")
      return <SubagentPanel sessionId={sessionId} target={subagentTarget} onClose={close} lead={lead} controls={null} />;
    // 功能登记的面板（插件面板 `plugin:<id>`）。拖出 / 新窗口要 Rust 侧认这种 kind，没认的就不给。
    const feature = panelFor(kind);
    if (feature) {
      const Panel = feature.Panel;
      return <Panel kind={kind} sessionId={sessionId} onClose={close} lead={feature.poppable ? lead : null} controls={null} />;
    }
    return (
      <FilesPanel
        key={sessionId ?? "none"}
        sessionId={sessionId}
        cwd={session?.cwd ?? null}
        target={fileTarget?.threadId === sessionId ? fileTarget : null}
        onTargetHandled={onFileHandled}
        finding={finding}
        onFinding={onFinding}
        onClose={close}
        lead={lead}
        controls={null}
      />
    );
  };

  return (
    // 上面一行标签（当前打开的面板，点一下翻过去），下面才是面板内容。
    <div className="side-stack flex min-w-0 w-full flex-1 flex-col border-l border-line-soft">
      <SideTabs
        kinds={panes.kinds}
        active={active}
        meta={panelMeta}
        badge={badge}
        hovered={hovered}
        onHover={setHovered}
        onPick={onFront}
        // 「再叠一页」和「在新窗口打开」对着翻到的那页；各面板头栏里不再各放一份
        // （头栏只放面板自己的动作，放不下的进「⋯」）。
        actions={
          <PanelControls
            open={panes.kinds}
            onSplit={onFront}
            onPopOut={canPopOut(active) ? () => void openPanelWindow(active, sessionId!).then((ok) => ok && onClose(active)) : null}
          />
        }
        sideToggle={sideToggle}
      />
      <PanelStack
        kinds={panes.kinds}
        active={active}
        hovered={hovered}
        onHover={setHovered}
        // 每个面板各包一层：一个面板抛错只换掉那一页（还能关），不连累对话区和别的面板。
        render={(kind) => (
          <ErrorBoundary label={panelMeta(kind).label} resetKey={`${kind}\n${sessionId ?? ""}`} onClose={() => onClose(kind)}>
            {body(kind)}
          </ErrorBoundary>
        )}
        meta={panelMeta}
        badge={badge}
        overlay={(kind) => (popping === kind ? <PoppingOverlay /> : null)}
        onFront={onFront}
      />
    </div>
  );
}

/** 标签行上的名字和图标：内置面板查 PANELS，功能面板查它登记的 label / icon。 */
function panelMeta(kind: SidePanel): SideTabMeta {
  const builtin = PANELS.find((p) => p.kind === kind);
  if (builtin) return { label: builtin.label, icon: builtin.icon };
  const feature = panelFor(kind);
  const label = typeof feature?.label === "function" ? feature.label(kind) : feature?.label;
  return { label: label || kind.split(":")[0], icon: feature?.icon ?? PanelRight };
}

/** 拖出窗口时盖在那一栏上：描蓝 + 提示（同工作台的格子）。 */
function PoppingOverlay() {
  return (
    <>
      <div className="pointer-events-none absolute inset-0 z-10 rounded-lg ring-2 ring-inset ring-accent" />
      <div className="enter-fade pointer-events-none absolute inset-x-0 top-14 z-10 flex justify-center">
        <span className="rounded-full bg-ink/80 px-3 py-1 text-[11px] font-medium text-white shadow-lg">
          拖到窗口外松手，开成独立窗口
        </span>
      </div>
    </>
  );
}
