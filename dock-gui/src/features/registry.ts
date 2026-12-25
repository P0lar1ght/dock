// 功能按类型登记到宿主（#181 阶段 4f）：宿主只管布局，不认识具体功能。
// 一个功能放在 features/<name>/，在自己的 index.ts 里往这里登记；main.tsx 引一次。
//
// 类型：
// - 右侧面板：按 kind 前缀认领（`plugin:<id>`），宿主没认出的 kind 来这里找。
// - 分屏菜单分组：「+」菜单里内置面板下面的一组。
// - 工具卡：头部图标、展开时可以换掉默认正文（插件视图）、标题行下面的附件（MCP App 界面）。
// - 设置页插件行：行内操作 + 展开区（插件设置卡）。
// - 输入框工具栏：右组最前面的小部件（状态项）。
// - 输入框输入源：发送键左边的按钮 + 输入框下方的空位，能读写输入框的字（语音输入）。
// - 轮次脚注：一轮结束后、回复操作行上面的卡片（这一轮改了哪些文件）。
// - 文件预览：文件面板按文件名找预览器（表格、文档）。
// - 回复里的媒体：`![说明](路径)` 画成图 / 视频 / 语音 / 表格（只有一个）。
// - 文件编辑器：文件面板里改文本文件用的编辑器（只有一个）。
// - 侧栏整页：导航里多一项，点开盖住会话区的一整页（记忆图谱）。
// - 独立窗口：按 URL 查询参数认领一扇窗整页画什么（CUA 悬浮画中画）。
// - 输入框命令：敲「/」列出来的桌面端命令（基本的一套在 features/commands）。
// - 主窗口后台：主窗口启动时跑、不画东西，看所有网关上的会话（CUA 画中画什么时候开）。
//
// 加新类型：在这里加一张表 + 一个宿主插槽，别让宿主 import 功能目录。

import { createContext, useContext, useSyncExternalStore, type ComponentType, type ReactNode } from "react";
import type { LucideIcon } from "lucide-react";
import type { DiffFile, ToolStatus, TurnChanges } from "dock-core";
import type { ComposerSettings, ImageInput, SessionSummary } from "../model";
import type { DockStore, SendMode } from "../dock/store";
import type { PathTarget } from "../components/markdown/pathLink";
import type { MediaItem, MediaLayout } from "../components/markdown/media";
import { prefs } from "../dock/prefs.ts";

/** 宿主给功能用的能力（App 提供）。 */
export interface FeatureHost {
  /** 在右侧打开一个面板（已开着就不动）。 */
  openPanel: (kind: string) => void;
  /** 关掉右侧某个面板。 */
  closePanel: (kind: string) => void;
  /** 会话区顶部的轻提示（2 秒淡出）。 */
  toast: (text: string) => void;
}

const noHost: FeatureHost = { openPanel() {}, closePanel() {}, toast() {} };
export const FeatureHostContext = createContext<FeatureHost>(noHost);
export const useFeatureHost = () => useContext(FeatureHostContext);

// ---- 输入框命令 ----
// 桌面端自己的命令：做的是桌面端的动作（开页面、开面板、改这个会话的设置），不借终端的。
// 终端的命令归终端，这里不列也不跑；技能、工作流、插件登记的命令由 Dock 报上来，各端共用。

export interface CommandHost {
  threadId: string;
  store: DockStore;
  settings: ComposerSettings;
  /** 新对话页：会话还没开始。 */
  draft: boolean;
  /** 右侧开一个面板。 */
  openPanel: (kind: string) => void;
  /** 填进输入框，不发。 */
  fill: (text: string) => void;
  /** 输入框上方的一条提示。 */
  say: (body: string, title?: string) => void;
  /** 输入框自己的几样。 */
  startGoal: (text: string) => Promise<boolean>;
  armGoal: () => void;
  openContext: () => void;
  setModel: (id: string) => void;
  setReasoning: (effort: string) => void;
  compact: () => void;
}

export interface CommandOption {
  /** 选中后当参数交给 `run`。 */
  value: string;
  label: string;
  note?: string;
}

export interface CommandEntry {
  /** 不带「/」，小写。 */
  name: string;
  aliases?: string[];
  description: string;
  /** 参数是几选一：敲了空格就列出来。 */
  options?: (host: CommandHost) => CommandOption[];
  /** 要有会话才用得上（右侧面板这类）：新对话页里敲了给一句提示。 */
  needsSession?: boolean;
  /** 不进菜单（`/help`：菜单本身就是帮助）。 */
  hidden?: boolean;
  run: (host: CommandHost, args: string) => void | Promise<unknown>;
}

const commands: CommandEntry[] = [];

export function registerCommand(...entries: CommandEntry[]) {
  commands.push(...entries);
}

export const commandEntries = () => commands;

/** 叫主窗口做一件事（`dock:…` 事件）；没人接（单独的会话窗）回 `false`。 */
export function askApp(name: string, detail?: unknown): boolean {
  return !window.dispatchEvent(new CustomEvent(name, { detail, cancelable: true }));
}

// ---- 侧栏整页 ----

export interface NavPageProps {
  /** 侧栏收起时左上角浮着窗口按钮：页头让开。 */
  insetLeft: boolean;
  /** 正在看的项目目录（没有会话时是最近用过的那个）；一个都没有是 `null`。 */
  cwd: string | null;
  /** 侧栏「项目」里的目录（页面里切项目用）。 */
  projects: { name: string; path: string }[];
}

export interface NavPageEntry {
  /** 页面 id；导航里的 key 是 `feature:<id>`。 */
  id: string;
  label: string;
  icon: LucideIcon;
  Page: ComponentType<NavPageProps>;
}

const navPages: NavPageEntry[] = [];

export function registerNavPage(entry: NavPageEntry) {
  navPages.push(entry);
}

export const navPageEntries = () => navPages;

/** 导航 key（`feature:<id>`）对应的整页；不是功能登记的页回 `undefined`。 */
export function navPageFor(key: string | null): NavPageEntry | undefined {
  if (!key?.startsWith("feature:")) return undefined;
  return navPages.find((p) => `feature:${p.id}` === key);
}

// ---- 工作区模式 ----
// 侧栏品牌行多一个开关：点了这个模式的画面盖住整个窗口（侧栏也盖住；经典界面照旧挂着不卸载，
// 切回来什么都不丢）。左上角的系统红绿灯由模式自己让开（components/chrome 的 TrafficLights）。
// 模式要的会话区零件由宿主按需画好递进来：功能目录不认识 App 的状态。

export interface WorkspaceModeProps {
  /** 不带欢迎语的新对话输入框（在哪跑 / 项目 / 预设 + 输入框）；发出第一条后回调新会话 id。 */
  renderNewChat: (onStarted: (sessionId: string) => void) => ReactNode;
  /** 一个会话的输入区（排队、待处理卡、目标条、后台任务、输入框）。外面包 `GatewayScope` 就画那台的会话，默认前台。 */
  renderSessionInput: (session: SessionSummary) => ReactNode;
  /** 一个会话的完整会话区（头栏 + 对话流 + 输入区）。同上，按 `GatewayScope`。 */
  renderSession: (session: SessionSummary, onClose: () => void) => ReactNode;
  /** 切回经典界面，打开 `sessionId`（`host` 不是前台时先切过去，等经典界面换好那台的工作区再打开）。 */
  openClassic: (sessionId: string | null, host?: string) => void;
}

export interface WorkspaceModeEntry {
  /** 存进偏好 `workspaceMode` 的 id。 */
  id: string;
  label: string;
  /** 右上角模式开关里写的短名（不给用 `label`）。 */
  short?: string;
  icon: LucideIcon;
  Mode: ComponentType<WorkspaceModeProps>;
}

const workspaceModes: WorkspaceModeEntry[] = [];

export function registerWorkspaceMode(entry: WorkspaceModeEntry) {
  workspaceModes.push(entry);
}

export const workspaceModeEntries = () => workspaceModes;

/** 偏好里存的模式 id 对应的登记；空串 / 没登记（功能被拿掉了）回 `undefined` = 经典界面。 */
export function workspaceModeFor(id: string): WorkspaceModeEntry | undefined {
  return id ? workspaceModes.find((m) => m.id === id) : undefined;
}

// ---- 右侧面板 ----

export interface PanelProps {
  kind: string;
  sessionId: string | null;
  onClose: () => void;
  /** 头栏最左边（拖手）。 */
  lead: ReactNode;
  /** 关闭按钮左边（分屏菜单、新窗口）。 */
  controls: ReactNode;
  /** 在拖出来的独立窗里（自己一条连接；`perSession` 的面板跟着拖出时的会话，别的不跟）。 */
  detached?: boolean;
}

interface PanelEntry {
  /** 认领 `prefix` 和 `prefix:...`。 */
  prefix: string;
  Panel: ComponentType<PanelProps>;
  /** 能不能拖出 / 开成独立窗口（要 Rust 侧认这种 kind）。 */
  poppable: boolean;
  /** 拖出的独立窗跟着拖出时的会话（URL 带 `session`），面板拿得到 `sessionId`；默认不跟。 */
  perSession?: boolean;
  /** 同前缀只留一页：再开一个同前缀的 kind 就换掉原来那页（面板自己有切换）。 */
  single?: boolean;
  /** 压在下面时页边上的名字和图标（面板叠放，见 components/PanelStack.tsx）。 */
  label?: string | ((kind: string) => string);
  icon?: LucideIcon;
}

const panels: PanelEntry[] = [];

export function registerPanel(entry: PanelEntry) {
  panels.push(entry);
}

export function panelFor(kind: string): PanelEntry | undefined {
  return panels.find((p) => kind === p.prefix || kind.startsWith(`${p.prefix}:`));
}

// ---- 分屏菜单分组 ----

export interface SplitGroupProps {
  /** 已经开着的面板。 */
  open: string[];
  onSplit: (kind: string) => void;
  /** 关掉菜单。 */
  close: () => void;
}

const splitGroups: ComponentType<SplitGroupProps>[] = [];

export function registerSplitGroup(Group: ComponentType<SplitGroupProps>) {
  splitGroups.push(Group);
}

export const useSplitGroups = () => splitGroups;

// ---- 右侧面板菜单项（「再叠一页」里的一行） ----

export interface PanelMenuItem {
  /** 打开这种面板（`前缀:参数`，功能登记的那种）。 */
  kind: `${string}:${string}`;
  /** 同前缀算同一个（single 的面板换了参数也只留一页；判断「已打开」用这个）。 */
  prefix: string;
  label: string;
  icon?: LucideIcon;
}

/** 自己有菜单组的面板（插件面板 / MCP 应用）不在这里登记，它们按实例列。 */
const panelMenuItems: PanelMenuItem[] = [];

export function registerPanelMenuItem(item: PanelMenuItem) {
  panelMenuItems.push(item);
}

export const usePanelMenuItems = () => panelMenuItems;

// ---- 右侧面板入口（工具面板里的行） ----

export interface PanelEntryGroupProps {
  /** 在右侧打开一个面板（宿主给）。 */
  onOpen: (kind: string) => void;
  /** 正在看的会话；新对话页是 `null`。 */
  threadId: string | null;
}

/** 一组入口行：插件面板、MCP 应用这些「挂载了才有」的入口。 */
const panelEntryGroups: ComponentType<PanelEntryGroupProps>[] = [];

export function registerPanelEntryGroup(Group: ComponentType<PanelEntryGroupProps>) {
  panelEntryGroups.push(Group);
}

export const usePanelEntryGroups = () => panelEntryGroups;

// ---- 工具卡 ----

export interface ToolBodyProps {
  threadId: string;
  /** 工具调用 id（`tool/view` 的 itemId）。 */
  itemId: string;
  toolName: string;
  args: Record<string, unknown>;
  /** 宿主原本要画的正文（原始输出）。 */
  raw: ReactNode;
}

/** 工具卡标题行下面的附件：不用展开就在，运行中也在。 */
export interface ToolAttachmentProps {
  threadId: string;
  itemId: string;
  toolName: string;
  args: Record<string, unknown>;
  status: ToolStatus;
  /** 开始时间（毫秒）：比页面打开早的是历史里的调用。 */
  startedAt?: number;
  /** 工具回的原文（跑完才有）。 */
  output?: string;
}

export interface ToolCardFeature {
  /**
   * 头部图标：回 null = 不管。这是 hook——登记都在启动时完成、顺序固定，
   * 宿主每次按同样顺序调用，符合 hook 规则。
   */
  useIcon?: (toolName: string, args: Record<string, unknown>) => LucideIcon | null;
  /** 包住默认正文：不接管就原样画 `raw`。只在知道线程和调用 id 时用（主会话的工具卡）。 */
  Body?: ComponentType<ToolBodyProps>;
  /** 标题行下面的附件（不接管就回 null）。同样只给主会话的工具卡。 */
  Attachment?: ComponentType<ToolAttachmentProps>;
  /** 这次调用是这一轮的产物：轮次结束后不随过程折起来（同画布卡）。不是 hook，要便宜。 */
  isArtifact?: (toolName: string, args: Record<string, unknown>) => boolean;
  /**
   * 产物跑着的时候也不能挪（里面有 iframe：一轮结束时从折叠区挪出来会换一棵 React 子树，
   * 卸了重挂、状态全丢）：从头就排在折叠区外面。代价是跑着时它排在这一轮过程的后面，
   * 不在调用发生的位置——没有 iframe 的产物别开（工作流卡、草稿卡跑着时就留在原位）。
   */
  keepMounted?: boolean;
}

const toolCards: ToolCardFeature[] = [];

export function registerToolCard(feature: ToolCardFeature) {
  toolCards.push(feature);
}

export const toolCardFeatures = () => toolCards;

// isArtifact 这类判断要等功能自己的数据（MCP App 的工具表）到了才准：数据变了功能调
// bumpToolCards()，用到判断的宿主组件挂 useToolCardRevision() 重渲染。
let toolCardRevision = 0;
const toolCardListeners = new Set<() => void>();

export function bumpToolCards() {
  toolCardRevision += 1;
  toolCardListeners.forEach((fn) => fn());
}

export function useToolCardRevision(): number {
  return useSyncExternalStore(
    (fn) => {
      toolCardListeners.add(fn);
      return () => {
        toolCardListeners.delete(fn);
      };
    },
    () => toolCardRevision,
  );
}

// ---- 设置页插件行 ----

export interface PluginRowProps {
  pluginId: string;
  /** 行内操作区（「配置」按钮）会被画在宿主原有操作左边。 */
  children: (parts: { action: ReactNode; panel: ReactNode }) => ReactNode;
}

const pluginRows: ComponentType<PluginRowProps>[] = [];

export function registerPluginRow(Row: ComponentType<PluginRowProps>) {
  pluginRows.push(Row);
}

export const usePluginRows = () => pluginRows;

/** 插件页里的设置卡表单。功能在启动时登记，宿主按插件 id 挂上。 */
let pluginSettingsPanel: ComponentType<{ pluginId: string }> | null = null;

export function registerPluginSettingsPanel(Panel: ComponentType<{ pluginId: string }>) {
  pluginSettingsPanel = Panel;
}

export const pluginSettingsPanelEntry = () => pluginSettingsPanel;

// ---- 轮次脚注 ----

export interface TurnFooterProps {
  threadId: string;
  /** 投影里的轮次 id（同 `item/user_message` 的 `turnId`）。 */
  turnId: string;
}

const turnFooters: ComponentType<TurnFooterProps>[] = [];

export function registerTurnFooter(Footer: ComponentType<TurnFooterProps>) {
  turnFooters.push(Footer);
}

export const useTurnFooters = () => turnFooters;

/** 一个文件的 diff：取着、取到了（`null` = 改完又改回去了）、取不到。 */
export type FileDiff = { kind: "loading" } | { kind: "ok"; file: DiffFile | null } | { kind: "error"; message: string };

/** 「这一轮改了哪些文件」那张卡要画的东西和能做的事；换一套画法的对话流（TranscriptStage.Changes）照它画。 */
export interface TurnChangesView {
  threadId: string;
  turnId: string;
  changes: TurnChanges;
  diffOf: (path: string) => FileDiff;
  /** 第一次展开某个文件时叫一声，才去取 diff。 */
  loadDiff: () => void;
  /** 点一下变成「确认」，再点一下才动手。 */
  revert: () => void;
  confirming: boolean;
  busy: boolean;
  /** 撤销没全成时的说明。 */
  note: string | null;
}

// ---- 输入框工具栏 ----

const composerItems: ComponentType<{ threadId: string }>[] = [];

export function registerComposerItem(Item: ComponentType<{ threadId: string }>) {
  composerItems.push(Item);
}

export const useComposerItems = () => composerItems;

// ---- 输入框输入源 ----
// 往输入框里写字的功能（语音输入）：发送键左边一个按钮；要画东西就 createPortal 进输入框下方那条空位。
// 没有功能登记时宿主在同一个位置留「即将推出」的麦克风。

export interface ComposerEditor {
  /** 现在的文字和选区。 */
  read: () => { text: string; start: number; end: number };
  /** 换掉整段文字，光标停在 `caret`（草稿、输入框高度跟着更新）。 */
  write: (text: string, caret: number) => void;
  focus: () => void;
  /** 输入框的根节点（判断焦点、是不是被 inert 盖住）；还没挂上是 null。 */
  root: () => HTMLElement | null;
  /** 输入框本身（量光标位置用）；还没挂上是 null。 */
  textarea: () => HTMLTextAreaElement | null;
}

export interface ComposerInputProps {
  threadId: string;
  editor: ComposerEditor;
  /** 输入框下方、和输入框同宽的空位（空着不占地方）；还没挂上是 null。 */
  below: HTMLElement | null;
}

const composerInputs: ComponentType<ComposerInputProps>[] = [];

export function registerComposerInput(Input: ComponentType<ComposerInputProps>) {
  composerInputs.push(Input);
}

export const useComposerInputs = () => composerInputs;

// ---- 独立窗口 ----

export interface WindowRoute {
  /** 认不认这扇窗的 URL 查询参数（主窗口、聊天窗、面板窗之前先问这里）。 */
  match: (query: URLSearchParams) => boolean;
  Window: ComponentType<{ query: URLSearchParams }>;
  /**
   * 整窗透明的浮窗：页面底放透明（<html data-overlay>）、不套原生玻璃材质、
   * 不发系统通知（它订的会话主窗口也订着，通知由主窗口发）。
   */
  overlay?: boolean;
}

const windowRoutes: WindowRoute[] = [];

export function registerWindowRoute(route: WindowRoute) {
  windowRoutes.push(route);
}

export const windowRouteFor = (query: URLSearchParams): WindowRoute | null => windowRoutes.find((r) => r.match(query)) ?? null;

// ---- 主窗口后台 ----

type AppWatcher = () => () => void;
const appWatchers: AppWatcher[] = [];

/** 主窗口挂上时调 `start`，卸下时调它回的清理函数。独立窗不跑。 */
export function registerAppWatcher(start: AppWatcher) {
  appWatchers.push(start);
}

export const appWatcherEntries = () => appWatchers;

// ---- 跟着会话的后台功能 ----

const threadWatchers: ComponentType<{ threadId: string }>[] = [];

/**
 * 跟着当前显示的会话、不画东西的功能（订推送、开面板）。挂在输入框旁边：会话在屏幕上才挂，
 * 能用 `useFeatureHost` 开面板。
 */
export function registerThreadWatcher(Watcher: ComponentType<{ threadId: string }>) {
  threadWatchers.push(Watcher);
}

export const useThreadWatchers = () => threadWatchers;

// ---- 文件预览 ----

/** 宿主（文件面板）已经读到的：文本带正文；表格 / 文档这类只读了大小。 */
export interface PreviewFile {
  path: string;
  size: number;
  modifiedMs?: number;
  /** 文本才有：宿主读到的正文（可能被截断）。 */
  text?: string;
  truncated?: boolean;
}

/** 存好的文件（fs/write 的回包）。 */
export interface SavedPreviewFile {
  path: string;
  size: number;
  modifiedMs?: number;
}

/**
 * 宿主让预览器进入编辑（表格）。保存按钮、⌘S、冲突提示、「没保存要不要存」都是宿主的，
 * 预览器只管改数据，把「怎么存」交给宿主。
 */
export interface PreviewEditing {
  /** 宿主打开了编辑。 */
  active: boolean;
  /** 有没有没保存的修改。 */
  onDirty: (dirty: boolean) => void;
  /** 交出保存：`force` = 不比对修改时间（覆盖保存）。期间被改过就抛 conflict（宿主处理）。 */
  bind: (save: ((force: boolean) => Promise<SavedPreviewFile>) | null) => void;
  /** 现在能不能编辑；不能就给原因（还没读完、太大、格式不支持）。 */
  onEditable: (reason: string | null) => void;
}

export interface FilePreviewProps {
  threadId: string;
  file: PreviewFile;
  /** 底栏左边的状态（「12,345 行 · 已读 42%」）；null 用宿主默认的。 */
  onStatus: (text: string | null) => void;
  /** 能编辑的预览器（`editable`）才给。 */
  edit?: PreviewEditing;
}

export interface FilePreviewEntry {
  /** 按文件名（小写）认领。 */
  match: (name: string) => boolean;
  Viewer: ComponentType<FilePreviewProps>;
  /** 二进制格式：宿主只取大小，不读正文，也不给「源码」。 */
  binary: boolean;
  /** 宿主开始读这个文件时调：预览器的代码和读元数据并行加载。 */
  preload?: () => void;
  /** 能在预览里改（表格）：宿主给 `edit`，显示「编辑」。 */
  editable?: boolean;
}

const filePreviews: FilePreviewEntry[] = [];

export function registerFilePreview(entry: FilePreviewEntry) {
  filePreviews.push(entry);
}

export function filePreviewFor(name: string): FilePreviewEntry | undefined {
  const lower = name.toLowerCase();
  return filePreviews.find((p) => p.match(lower));
}

// ---- 回复里的媒体 ----

export interface ReplyMediaProps {
  /** 挨着写的一组；行内、表格里的通常只有一条。 */
  items: MediaItem[];
  layout: MediaLayout;
}

let replyMedia: ComponentType<ReplyMediaProps> | null = null;

export function registerReplyMedia(Media: ComponentType<ReplyMediaProps>) {
  replyMedia = Media;
}

/** 没登记时宿主只写说明文字，不去加载。 */
export const replyMediaEntry = () => replyMedia;

// ---- 文件编辑器 ----

export interface FileEditorProps {
  /** 相对路径：认语言用。 */
  path: string;
  /** 打开时的内容；换了它（或 path）编辑器才重建。 */
  initial: string;
  /** 内容变了：给一个取当前全文的函数（别每敲一个字就拼一遍整份）。 */
  onChange: (read: () => string) => void;
  /** ⌘S。 */
  onSave: () => void;
  /** 打开后跳到这一行（从 1 起）。 */
  line?: number | null;
  /** 光标动了：行、列都从 1 起。 */
  onCursor?: (line: number, column: number) => void;
}

export interface FileEditorEntry {
  Editor: ComponentType<FileEditorProps>;
  /** 预先加载编辑器的代码（打开文本文件时就调，点「编辑」不用等）。 */
  preload: () => void;
}

let fileEditor: FileEditorEntry | null = null;

export function registerFileEditor(entry: FileEditorEntry) {
  fileEditor = entry;
}

export const fileEditorEntry = () => fileEditor;

// ---- 输入框 @ 提及 ----

/** 输入框里 `@` 补全的一项。 */
export interface MentionItem {
  key: string;
  /** 菜单里的名字（如 `@本机:s1`）。 */
  label: string;
  desc: string;
  /** 名字的颜色 / 字体（工作区模式用自己的手写体）。 */
  labelColor?: string;
  labelClassName?: string;
  /** 名字前的小圆点颜色（状态）。 */
  dot?: string;
}

/**
 * 输入框的 `@` 补全：谁在外面包了这个 context，输入框里打 `@` 就列它给的项；选中后名字（`label`）
 * 作为一个提及留在输入框里、按项的颜色高亮，不跳走。发送时消息里有提及：去掉提及的那段话交给
 * `send` 发到这些会话（`keys`，按出现顺序、去重），不走这个输入框自己的会话。没包就没有 `@` 补全。
 */
export interface ComposerMentions {
  group: string;
  items: () => MentionItem[];
  /** 回没发出去的那几个 key（空 = 都发出去了）。 */
  send: (keys: string[], message: string, images: ImageInput[], mode: SendMode) => Promise<string[]>;
  /** 外面（如快捷提及条）往输入框里插一个提及：订阅，回退订。 */
  subscribe?: (insert: (key: string) => void) => () => void;
}

/** 消息里的一个提及：`label` 在 `[start, end)`。 */
export interface MentionHit {
  key: string;
  start: number;
  end: number;
  color?: string;
}

/**
 * 找出 `text` 里的提及：和某项的 `label` 完全一样、前后是开头 / 结尾 / 空白的那几段。
 * 名字长的先认（`@vps:s12` 不会被认成 `@vps:s1`）。按位置排好。
 */
export function findMentions(text: string, items: MentionItem[]): MentionHit[] {
  const hits: MentionHit[] = [];
  const taken = new Array<boolean>(text.length).fill(false);
  for (const item of [...items].sort((a, b) => b.label.length - a.label.length)) {
    if (!item.label) continue;
    for (let at = text.indexOf(item.label); at !== -1; at = text.indexOf(item.label, at + 1)) {
      const end = at + item.label.length;
      if (at > 0 && !/\s/.test(text[at - 1])) continue;
      if (end < text.length && !/\s/.test(text[end])) continue;
      if (taken.slice(at, end).some(Boolean)) continue;
      taken.fill(true, at, end);
      hits.push({ key: item.key, start: at, end, color: item.labelColor });
    }
  }
  return hits.sort((a, b) => a.start - b.start);
}

/** 去掉提及之后的那段话（多出来的空白收一收）。 */
export function stripMentions(text: string, hits: MentionHit[]): string {
  let out = "";
  let from = 0;
  for (const h of hits) {
    out += text.slice(from, h.start);
    from = h.end;
  }
  out += text.slice(from);
  return out.replace(/[ \t]{2,}/g, " ").replace(/^[ \t]+|[ \t]+$/gm, "").trim();
}

export const ComposerMentionsContext = createContext<ComposerMentions | null>(null);

// ---- 工具调用挂哪个面板 ----

/**
 * 某次工具调用有没有自己的界面面板（MCP App 的 `mcp-app:<server>:<uri>`）：功能登记一个解析器，
 * 别的地方（Spatial Workspace 的画布）按调用问「它的界面是哪个面板 kind」，不用 import 那个功能。
 * 解析器依赖异步拉到的工具表：`subscribe` 在表变了时通知。
 */
export interface ToolPanelResolver {
  /** `host`：调用发生在哪台（`"local"` 或远程 id）；不给 = 前台。 */
  resolve: (toolName: string, args: Record<string, unknown>, host?: string) => string | null;
  subscribe: (fn: () => void) => () => void;
}

const toolPanelResolvers: ToolPanelResolver[] = [];
let toolPanelVersion = 0;
const toolPanelListeners = new Set<() => void>();

export function registerToolPanelResolver(r: ToolPanelResolver) {
  toolPanelResolvers.push(r);
  r.subscribe(() => {
    toolPanelVersion += 1;
    toolPanelListeners.forEach((fn) => fn());
  });
}

/** 这次调用的界面面板 kind；没有回 `null`。 */
export function toolPanelFor(toolName: string, args: Record<string, unknown>, host?: string): string | null {
  for (const r of toolPanelResolvers) {
    const kind = r.resolve(toolName, args, host);
    if (kind) return kind;
  }
  return null;
}

/** 解析器背后的工具表变了就变的版本号（用它当依赖重算）。 */
export function useToolPanelVersion(): number {
  return useSyncExternalStore(
    (fn) => {
      toolPanelListeners.add(fn);
      return () => {
        toolPanelListeners.delete(fn);
      };
    },
    () => toolPanelVersion,
  );
}

// ---- 工作区模式接管「打开…」 ----
// 工作区模式盖着整个窗口：这时要打开的东西（面板、文件、子代理、别的会话）都得开在模式自己的画面里。
// 交给底下的经典界面，用户看不见、也关不掉。所有「打开…」都先走这一个口，不要各处自己判断。

/**
 * 要打开什么。`host`（`"local"` 或远程 id）+ `threadId` = 哪个会话的；`threadId` 为 `null` = 模式里正在看的那个
 * （快捷键这类不带会话的）。
 */
export type WorkspaceOpen = { host: string; threadId: string | null } & (
  | { open: "panel"; kind: string; /** 已经翻到它就合上（快捷键）。 */ toggle?: boolean; /** 文件面板：弹快速打开。 */ find?: boolean }
  | { open: "file"; target: PathTarget }
  | { open: "subagent"; agentId: string | null }
  | { open: "session" }
);

let workspaceOpener: ((what: WorkspaceOpen) => void) | null = null;

/** 模式挂上时登记：开着时所有「打开…」都交给它。返回注销函数。 */
export function setWorkspaceOpener(fn: (what: WorkspaceOpen) => void): () => void {
  workspaceOpener = fn;
  return () => {
    if (workspaceOpener === fn) workspaceOpener = null;
  };
}

/** 宿主用：模式开着就交给它，回 `true`；没开回 `false`，由经典界面自己开。 */
export function openInWorkspace(what: WorkspaceOpen): boolean {
  if (!prefs.get().workspaceMode || !workspaceOpener) return false;
  workspaceOpener(what);
  return true;
}
