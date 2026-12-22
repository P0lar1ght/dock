// Spatial 右侧那一栏开着什么。只跟一个会话：点的是哪个会话里的东西，栏就是哪个会话的。
//
// - 收起（Esc、折叠按钮、离开这个会话）只是藏起来，面板还挂着：没保存的修改、浏览器画面都在，叫得回来；
// - 叉掉最后一页才真的没了；换成别的会话的东西就从头来。

import { closePane, frontPane, NO_PANES, togglePane, type Panes } from "../../components/panes.ts";
import type { FileTarget, SubagentSeek } from "../../components/SidePanels";
import type { SidePanel } from "../../components/ToolPanel";
import type { WorkspaceOpen } from "../registry";

export interface Side {
  host: string;
  id: string;
  shown: boolean;
  panes: Panes;
  file: FileTarget | null;
  subagent: SubagentSeek | null;
  finding: boolean;
}

export type At = { host: string; id: string };

/** 在 `at` 这个会话的栏里打开 `what`（`session` 不归这里管）。 */
export function openSide(cur: Side | null, at: At, what: WorkspaceOpen): Side | null {
  const mine = cur && cur.host === at.host && cur.id === at.id ? cur : null;
  const base: Side = mine ?? { host: at.host, id: at.id, shown: false, panes: NO_PANES, file: null, subagent: null, finding: false };
  const front = (kind: SidePanel): Side => ({ ...base, shown: true, panes: frontPane(base.panes, kind) });
  if (what.open === "file")
    return { ...front("files"), finding: false, file: { ...what.target, threadId: at.id, seq: Date.now() } };
  if (what.open === "subagent") return { ...front("subagents"), subagent: { agentId: what.agentId, seq: (base.subagent?.seq ?? 0) + 1 } };
  if (what.open !== "panel") return cur;
  const kind = what.kind as SidePanel;
  if (what.find) return { ...front(kind), finding: true };
  // 藏着的时候按快捷键是叫出来，不是合上。
  if (!what.toggle || !base.shown) return front(kind);
  const panes = togglePane(base.panes, kind);
  return panes.kinds.length ? { ...base, panes } : null;
}

/** 叉掉一页；一页不剩就整栏收掉。 */
export function closeSide(cur: Side | null, kind: SidePanel): Side | null {
  if (!cur) return null;
  const panes = closePane(cur.panes, kind);
  if (!panes.kinds.length) return null;
  return { ...cur, panes, finding: kind === "files" ? false : cur.finding };
}

export const hideSide = (cur: Side | null): Side | null => (cur?.shown ? { ...cur, shown: false } : cur);

/** 1D 至少留这么宽（比这窄，正文列和输入框就挤坏了）；面板至少这么宽，头栏按钮才放得下。 */
const ONE_D_MIN = 480;
const SIDE_MIN = 380;

/** 栏多宽。`ratio` = 左边占多少（拖过才有）；没拖过：先让 1D 留够两列（900），再给面板 420–640。 */
export function sideWidth(total: number, ratio: number | null): number {
  const want = ratio === null ? Math.min(640, Math.max(420, total - 900)) : total * (1 - ratio);
  return Math.round(Math.max(SIDE_MIN, Math.min(want, total - ONE_D_MIN)));
}

/** 底部输入框最宽多少；左下角「100% · 全景 · 撤销」要占多少（含边距），滑杆再加这么多。 */
const HUD_MAX = 780;
const CORNER = 200;
const SLIDER = 150;

/** 画布上那几座岛怎么摆。看画布自己多宽（右侧栏会把它挤窄），不看窗口；谁也不盖住谁。 */
export function chromeFit(width: number) {
  const beside = (width - HUD_MAX) / 2;
  /** 左下角那两座岛放不放：太窄了就让给输入框（⌘0、⇧1、⌘Z 照样能用）。 */
  const corner = width >= 720;
  return {
    /** 工具栏挪到标题下面一行（放一行会压住标题）。 */
    low: width < 1210,
    /** 工具栏里的「全部 / 在跑 / 等你」放不放。 */
    filters: width >= 600,
    corner,
    slider: beside >= CORNER + SLIDER,
    /** 输入框左边留多少：够宽就居中，不够就让开左下角。 */
    hudLeft: Math.round(Math.max(corner ? CORNER : 24, beside)),
  };
}
