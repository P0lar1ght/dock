// Spatial Workspace 的样式标准（字体、字号、颜色、线、状态色）：画布上的东西都从这里取，
// 不在组件里另写一套。规则见同目录 STYLE.md；改这里等于改全画布。

import type { SubagentStatus } from "dock-core";
import type { TodoStatus } from "../../components/tools/specs";
import type { CardStatus } from "./hosts";

// ---- 颜色（Excalidraw 色板） ----

/** 墨色：手绘线、标题。 */
export const INK = "#1e1e1e";
/** 主色（选中、主按钮）和它的浅 / 深。 */
export const PRIMARY = "#6965db";
export const PRIMARY_LIGHT = "#e0dfff";
export const PRIMARY_DARK = "#030064";
/** 次要线（分隔、次级框）。 */
export const LINE_SOFT = "#1e1e1e40";
/** 卡片底（白）和卡片里的次级底色（输入框、空态，Excalidraw 的浅灰纸面）。 */
export const CARD_BG = "#ffffff";
export const PAPER = "#f8f9fa";
/** 卡片里的小按钮悬停：浅紫底 + 主色字（Tailwind 类，整串写在这里才扫得到）。 */
export const HOVER = "hover:bg-[#f1f0ff] hover:text-[#6965db]";

// ---- 字（只有三种字体：手写 / 正文 / 等宽；字号只用这几档） ----

/**
 * 字的档位（Tailwind 类）：
 * - 手写（Excalifont）：只给「名字」——短名、分组标题、画布标题、小标签；不写长句。
 * - 正文（系统字体）：标题、内容、说明；长句一律用正文，读得快。
 * - 等宽：路径、命令、参数。
 */
export const TYPE = {
  /** 画布标题「Spatial Workspace」。 */
  handTitle: "sw-hand text-[26px] leading-[1.05] text-[#1e1e1e]",
  /** 卡片头上的短名 `@本机:s1`。 */
  handMention: "sw-hand text-[17px] leading-none",
  /** 小标签（分组、角标）。 */
  handLabel: "sw-hand text-[14px] leading-none text-ink-4",
  /** 卡片 / 节点标题。 */
  title: "text-[14.5px] font-semibold text-ink",
  /** 内容（一行动作、TODO 一项）。 */
  body: "text-[12px] leading-[1.45] text-ink-2",
  /** 内容里的动词 / 强调。 */
  bodyStrong: "text-[12px] font-medium text-ink",
  /** 说明、时间、计数。 */
  meta: "text-[11.5px] text-ink-4",
  /** 路径、命令。 */
  mono: "font-mono text-[11px] text-ink-3",
  /** 卡片里的地址、输入（等宽，颜色由用的地方定）。 */
  monoBare: "font-mono text-[11px]",
  /** 卡片里的小按钮、状态胶囊的字。 */
  action: "text-[11.5px] font-medium",
  /** 气泡里手写出来的动词（回复、思考、请求批准；见 handwrite.tsx）。 */
  handVerb: "text-[16px] leading-none",
  /** 会话节点的字全用手写（Excalidraw 那样：拉丁 Excalifont、中文 Xiaolai）：名字、说明、气泡内容、注脚、按钮。 */
  handName: "sw-hand text-[17px] leading-[1.2] text-ink",
  handBody: "sw-hand text-[14px] leading-[1.35] text-ink-2",
  handStrong: "sw-hand text-[14px] leading-[1.35] text-ink",
  handMeta: "sw-hand text-[13px] leading-[1.3] text-ink-4",
  handButton: "sw-hand text-[14px] leading-none",
  /** 头顶的状态记号（等你 ?、出错 ×）。 */
  handMark: "sw-hand text-[30px] leading-none",
} as const;

// ---- 线（roughjs） ----

export const STROKE = {
  /** 会话卡外框。 */
  card: 1.3,
  /** 要你处理的卡（等你）。 */
  emphasis: 2.4,
  /** 出错的卡。 */
  error: 1.8,
  /** 分叉出去的小节点（子代理、TODO）。 */
  branch: 1.2,
  /** 连线。 */
  edge: 1.3,
} as const;

/** 手绘的抖动：外框 1.1、连线 0.8、小节点 1.0。 */
export const ROUGHNESS = { frame: 1.1, edge: 0.8, branch: 1.0 } as const;

// ---- 状态色 ----

/** 会话状态：描边 / 胶囊底 / 字色 / 斜线填充 / 卡片底色。 */
export const TONES: Record<CardStatus, { label: string; stroke: string; pill: string; text: string; hachure: string | undefined; bg: string }> = {
  waiting: { label: "等你处理", stroke: "#f08c00", pill: "#fff3bf", text: "#b45309", hachure: "#ffd8a8", bg: "#fffbe6" },
  running: { label: "正在运行", stroke: "#1971c2", pill: "#d0ebff", text: "#1864ab", hachure: "#a5d8ff", bg: "#f1f8ff" },
  failed: { label: "出错了", stroke: "#e03131", pill: "#ffe3e3", text: "#c92a2a", hachure: "#ffc9c9", bg: "#fff5f5" },
  done: { label: "刚完成", stroke: "#2f9e44", pill: "#d3f9d8", text: "#2b8a3e", hachure: undefined, bg: "#f2fcf4" },
  idle: { label: "空闲", stroke: "#868e96", pill: "#f1f3f5", text: "#495057", hachure: undefined, bg: "#ffffff" },
};

/** 会话节点的「思考」云朵气泡（紫，和在跑的蓝分开）。 */
export const THOUGHT = { stroke: "#7048e8", bg: "#f8f6ff" } as const;

/** 子代理状态。 */
export const AGENT_TONES: Record<SubagentStatus, { stroke: string; label: string; hachure?: string }> = {
  running: { stroke: "#1971c2", label: "在跑", hachure: "#a5d8ff" },
  idle: { stroke: "#868e96", label: "空闲" },
  completed: { stroke: "#2f9e44", label: "完成" },
  failed: { stroke: "#e03131", label: "出错" },
  cancelled: { stroke: "#adb5bd", label: "已停" },
};

/** TODO 一项的状态（和子代理同一套：描边 + 在做的那项斜线填充）。 */
export const TODO_TONES: Record<TodoStatus, { stroke: string; label: string; hachure?: string; done?: boolean; dashed?: boolean }> = {
  in_progress: { stroke: "#1971c2", label: "在做", hachure: "#a5d8ff" },
  pending: { stroke: "#868e96", label: "待做" },
  completed: { stroke: "#2f9e44", label: "完成", done: true },
  awaiting_user: { stroke: "#f08c00", label: "等你", hachure: "#ffd8a8" },
  cancelled: { stroke: "#adb5bd", label: "不做了", done: true, dashed: true },
};

/** 应用卡（分叉出去的工具）：浏览器蓝、桌面紫、别的 MCP 青；手绘图标见 stamps。 */
export const APP_TONES = {
  browser: { label: "浏览器", stroke: "#1971c2", soft: "#e7f5ff", stamp: "arch/web-globe" },
  cua: { label: "桌面", stroke: "#9c36b5", soft: "#f8f0fc", stamp: "logo/terminal" },
  mcp: { label: "MCP", stroke: "#0c8599", soft: "#e3fafc", stamp: "logo/server-rack" },
} as const;

/** 主机色：短名按主机着色，一眼分得出是哪台。 */
const HOST_COLORS = ["#1971c2", "#0c8599", "#9c36b5", "#e8590c", "#2f9e44", "#c2255c"];
export function hostColor(host: string, seed: (s: string) => number): string {
  return host === "local" ? HOST_COLORS[0] : HOST_COLORS[1 + (seed(host) % (HOST_COLORS.length - 1))];
}
