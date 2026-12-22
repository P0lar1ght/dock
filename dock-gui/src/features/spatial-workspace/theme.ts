// Spatial Workspace 的样式标准（字体、字号、颜色、线、状态色）：画布上的东西都从这里取，
// 不在组件里另写一套。规则见同目录 STYLE.md；改这里等于改全画布。

import type { SubagentStatus } from "dock-core";
import type { TodoStatus } from "../../components/tools/specs";
import { ld } from "../../dock/colors";
import type { CardStatus } from "./hosts";

// ---- 深色（设置 › 外观 › 主题） ----

/**
 * 一个颜色在 Excalidraw 深色模式里的样子。Excalidraw 的深色是给整块画布加
 * `invert(93%) hue-rotate(180deg)`：白底变 #121212、黑墨变浅灰、彩色亮度反过来但色相不变。
 * 这里按同一个公式逐个颜色算（sRGB 上算，和浏览器的 CSS 滤镜一样），画布上的东西和
 * Excalidraw 深色看起来一致；网页画面、MCP App 这些内容不用跟着反相。
 */
export function excalidrawDark(hex: string): string {
  const h = hex.replace("#", "");
  const full = h.length <= 4 ? [...h].map((c) => c + c).join("") : h;
  const [r, g, b] = [0, 2, 4].map((i) => parseInt(full.slice(i, i + 2), 16) / 255);
  const alpha = full.length === 8 ? full.slice(6, 8) : "";
  // invert(0.93)
  const inv = [r, g, b].map((c) => 0.93 * (1 - c) + 0.07 * c);
  // hue-rotate(180deg)：CSS 滤镜的矩阵（cos = −1，sin = 0）
  const [ir, ig, ib] = inv;
  const out = [
    -0.574 * ir + 1.43 * ig + 0.144 * ib,
    0.426 * ir + 0.43 * ig + 0.144 * ib,
    0.426 * ir + 1.43 * ig - 0.856 * ib,
  ];
  const hex2 = (c: number) => Math.round(Math.min(1, Math.max(0, c)) * 255).toString(16).padStart(2, "0");
  return `#${out.map(hex2).join("")}${alpha}`;
}

/** 画布上的颜色：浅色原样，深色按 Excalidraw 的深色换（见 `excalidrawDark`）。 */
export const ex = (hex: string) => ld(hex, excalidrawDark(hex));
/** 同上，但不一定是十六进制（素材里的 transparent 之类照原样）。 */
export const exAny = (color: string) => (/^#[0-9a-fA-F]{3,8}$/.test(color) ? ex(color) : color);


// ---- 颜色（Excalidraw 色板） ----

/** 墨色：手绘线、标题。 */
export const INK = ex("#1e1e1e");
/** 主色（选中、主按钮）和它的浅 / 深。 */
export const PRIMARY = ex("#6965db");
export const PRIMARY_LIGHT = ex("#e0dfff");
export const PRIMARY_DARK = ex("#030064");
/** 次要线（分隔、次级框）。 */
export const LINE_SOFT = ex("#1e1e1e40");
/** 卡片底（白）和卡片里的次级底色（输入框、空态，Excalidraw 的浅灰纸面）。 */
export const CARD_BG = ex("#ffffff");
export const PAPER = ex("#f8f9fa");
/** 卡片里的小按钮悬停：浅紫底 + 主色字（Tailwind 类，整串写在这里才扫得到）。 */
export const HOVER = "hover:bg-[#f1f0ff] hover:text-[#6965db]";

// ---- 字（全是手写的：说话用手写体，代码用手写等宽体；字号只用这几档） ----

/**
 * 字的档位（Tailwind 类）。字体不在这里定：spatial.css 在 .sw-flow 上换了字体变量，
 * 里面的字（含借来的经典组件）默认就是手写体，`font-mono` 是手写等宽体（路径、命令、代码）。
 * `sw-hand` 只再加一点字距，给名字和节点上的短字。
 */
export const TYPE = {
  /** 画布标题「Spatial Workspace」。 */
  handTitle: "sw-hand text-[26px] leading-[1.05] text-[#1e1e1e]",
  /** 卡片头上的短名 `@本机:s1`。 */
  handMention: "sw-hand text-[17px] leading-none",
  /** 小标签（分组、角标）。 */
  handLabel: "sw-hand text-[14px] leading-none text-ink-4",
  /** 卡片 / 节点标题。 */
  title: "text-[15.5px] font-semibold text-ink",
  /** 内容（一行动作、TODO 一项）。 */
  body: "text-[13px] leading-[1.45] text-ink-2",
  /** 内容里的动词 / 强调。 */
  bodyStrong: "text-[13px] font-medium text-ink",
  /** 说明、时间、计数。 */
  meta: "text-[12.5px] text-ink-4",
  /** 路径、命令。 */
  mono: "font-mono text-[12px] text-ink-3",
  /** 卡片里的地址、输入（等宽，颜色由用的地方定）。 */
  monoBare: "font-mono text-[12px]",
  /** 卡片里的小按钮、状态胶囊的字。 */
  action: "text-[12.5px] font-medium",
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
  waiting: { label: "等你处理", stroke: ex("#f08c00"), pill: ex("#fff3bf"), text: ex("#b45309"), hachure: ex("#ffd8a8"), bg: ex("#fffbe6") },
  running: { label: "正在运行", stroke: ex("#1971c2"), pill: ex("#d0ebff"), text: ex("#1864ab"), hachure: ex("#a5d8ff"), bg: ex("#f1f8ff") },
  failed: { label: "出错了", stroke: ex("#e03131"), pill: ex("#ffe3e3"), text: ex("#c92a2a"), hachure: ex("#ffc9c9"), bg: ex("#fff5f5") },
  done: { label: "刚完成", stroke: ex("#2f9e44"), pill: ex("#d3f9d8"), text: ex("#2b8a3e"), hachure: undefined, bg: ex("#f2fcf4") },
  idle: { label: "空闲", stroke: ex("#868e96"), pill: ex("#f1f3f5"), text: ex("#495057"), hachure: undefined, bg: ex("#ffffff") },
};

/** 会话节点的「思考」云朵气泡（紫，和在跑的蓝分开）。 */
export const THOUGHT = { stroke: ex("#7048e8"), bg: ex("#f8f6ff") } as const;

/** 子代理状态。 */
export const AGENT_TONES: Record<SubagentStatus, { stroke: string; label: string; hachure?: string }> = {
  running: { stroke: ex("#1971c2"), label: "在跑", hachure: ex("#a5d8ff") },
  idle: { stroke: ex("#868e96"), label: "空闲" },
  completed: { stroke: ex("#2f9e44"), label: "完成" },
  failed: { stroke: ex("#e03131"), label: "出错" },
  cancelled: { stroke: ex("#adb5bd"), label: "已停" },
};

/** TODO 一项的状态（和子代理同一套：描边 + 在做的那项斜线填充）。 */
export const TODO_TONES: Record<TodoStatus, { stroke: string; label: string; hachure?: string; done?: boolean; dashed?: boolean }> = {
  in_progress: { stroke: ex("#1971c2"), label: "在做", hachure: ex("#a5d8ff") },
  pending: { stroke: ex("#868e96"), label: "待做" },
  completed: { stroke: ex("#2f9e44"), label: "完成", done: true },
  awaiting_user: { stroke: ex("#f08c00"), label: "等你", hachure: ex("#ffd8a8") },
  cancelled: { stroke: ex("#adb5bd"), label: "不做了", done: true, dashed: true },
};

/** 应用卡（分叉出去的工具）：浏览器蓝、桌面紫、别的 MCP 青；手绘图标见 stamps。 */
export const APP_TONES = {
  browser: { label: "浏览器", stroke: ex("#1971c2"), soft: ex("#e7f5ff"), stamp: "arch/web-globe" },
  cua: { label: "桌面", stroke: ex("#9c36b5"), soft: ex("#f8f0fc"), stamp: "logo/terminal" },
  mcp: { label: "MCP", stroke: ex("#0c8599"), soft: ex("#e3fafc"), stamp: "logo/server-rack" },
} as const;

/** 主机色：短名按主机着色，一眼分得出是哪台。 */
const HOST_COLORS = [ex("#1971c2"), ex("#0c8599"), ex("#9c36b5"), ex("#e8590c"), ex("#2f9e44"), ex("#c2255c")];
export function hostColor(host: string, seed: (s: string) => number): string {
  return host === "local" ? HOST_COLORS[0] : HOST_COLORS[1 + (seed(host) % (HOST_COLORS.length - 1))];
}

// ---- 空间组织：分区框（Zone）与便签（Sticky Note），参考 Excalidraw 色板 ----

export type ZoneColor = "violet" | "blue" | "green" | "amber" | "gray";
export const ZONE_TONES: Record<ZoneColor, { label: string; stroke: string; bg: string; tag: string }> = {
  violet: { label: "紫", stroke: ex("#6965db"), bg: ex("#f3f0ff4d"), tag: ex("#e0dfff") },
  blue: { label: "蓝", stroke: ex("#1971c2"), bg: ex("#e7f5ff4d"), tag: ex("#d0ebff") },
  green: { label: "绿", stroke: ex("#2f9e44"), bg: ex("#ebfbee4d"), tag: ex("#d3f9d8") },
  amber: { label: "橙", stroke: ex("#e8590c"), bg: ex("#fff4e64d"), tag: ex("#ffe8cc") },
  gray: { label: "灰", stroke: ex("#868e96"), bg: ex("#f8f9fa66"), tag: ex("#f1f3f5") },
};

export type NoteColor = "yellow" | "violet" | "blue" | "green" | "pink";
export const NOTE_TONES: Record<NoteColor, { label: string; stroke: string; bg: string; fold: string }> = {
  yellow: { label: "黄", stroke: ex("#e0a800"), bg: ex("#fff9db"), fold: ex("#ffec99") },
  violet: { label: "紫", stroke: ex("#7048e8"), bg: ex("#f3f0ff"), fold: ex("#e5dbff") },
  blue: { label: "蓝", stroke: ex("#1971c2"), bg: ex("#e7f5ff"), fold: ex("#d0ebff") },
  green: { label: "绿", stroke: ex("#2f9e44"), bg: ex("#ebfbee"), fold: ex("#d3f9d8") },
  pink: { label: "粉", stroke: ex("#d6336c"), bg: ex("#fff0f6"), fold: ex("#ffdeeb") },
};
