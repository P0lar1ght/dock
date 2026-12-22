// 输入框。设计：wonder-ui/chat/{ComposerV2,ComposerRunning,Images}。
// Enter 发送、Shift+Enter 换行，输入法组字时不发送。运行中 Enter 排队（排队条上可改插话）、
// ⌘Enter 停止并发送。
// 「+」/ 粘贴 / 拖进来加图（最多 4 张）；「/」开头弹命令下拉，整行交给 Dock 的 slash/execute。
// 「目标」胶囊（或 /goal）：这一条发出去就立成目标；模型左边的圆环看上下文占用（或 /context）。
// 设计：wonder-ui/chat/ComposerGoalContext。

import {
  Fragment,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ClipboardEvent,
  type DragEvent,
  type KeyboardEvent,
} from "react";
import { ArrowUp, ChevronDown, Goal, Hand, Mic, Plus, X } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import type { ComposerSettings, ContextBreakdown, ImageInput, SlashCommand, SlashResult } from "../model";
import { useGatewayId, type SendMode, useDockStore } from "../dock/store";
import { COMING_SOON } from "./chrome";
import { ContextRing } from "./ContextRing";
import {
  ComposerMentionsContext,
  findMentions,
  stripMentions,
  useComposerInputs,
  useComposerItems,
  useThreadWatchers,
  type ComposerEditor,
} from "../features/registry";
import { ImageViewer } from "./ImageViewer";
import { MAX_IMAGES, describeImage, prepareImage } from "./imageInput";
import { MenuButton } from "./Popover";
import { PlanUsageBadge } from "./PlanUsage";
import { refreshPlanUsage, usePlanUsage } from "../dock/planUsage";
import { imeComposing } from "../dock/ime";
import { withAlpha } from "../dock/colors";

const MAX_HEIGHT = 200;

const APPROVAL = [
  { id: "ask", label: "请求批准", hint: "逐次确认" },
  { id: "smart", label: "智能授权", hint: "仅高风险时询问" },
  { id: "auto", label: "自动批准", hint: "不再询问" },
];
const EFFORT: Record<string, string> = {
  "": "默认",
  none: "关",
  minimal: "极低",
  low: "低",
  medium: "中",
  high: "高",
  xhigh: "极高",
  max: "最高",
  ultra: "极致",
};

/** 用量页（ChatGPT 官方指定的「Manage usage」入口）。Grok 没有公开的固定用量页。 */
const USAGE_URLS: Record<string, string> = { chatgpt: "https://chatgpt.com/settings/usage" };
/** 订阅通道的 provider id → 标识上的名字（ChatGPT 官方原文是「Using ChatGPT plan」）。 */
const PLAN_NAMES: Record<string, string> = { chatgpt: "ChatGPT", grok: "Grok" };
const planName = (provider?: string | null) => (provider ? (PLAN_NAMES[provider] ?? provider) : "");
const usageUrl = (provider?: string | null) => (provider ? USAGE_URLS[provider] : undefined);

export interface ComposerActions {
  /** 成功回 true，输入框才清空（失败时文字和图都留着，改改再发）。 */
  onSend: (text: string, images: ImageInput[], mode: SendMode) => Promise<boolean>;
  onStop: () => void;
  onSetModel: (modelId: string) => void;
  onSetApproval: (mode: string) => void;
  onSetReasoning: (effort: string) => void;
  /** 命令表（第一次敲「/」时拉）。 */
  loadSlash: () => Promise<SlashCommand[]>;
  /** 跑一行斜杠命令；`null` = 出错了（错误已经显示在别处）。 */
  onSlash: (text: string) => Promise<SlashResult | null>;
  /** Dock 让打开一个插件面板（`kind: slot` 的斜杠命令，如 /cyberspace）。 */
  onOpenSlot?: (slot: string) => void;
  /** 把这一条立成目标发出去；成功回 true。 */
  onStartGoal: (text: string, images: ImageInput[]) => Promise<boolean>;
  /** 上下文圆环点开时拉明细。 */
  loadContext: () => Promise<ContextBreakdown>;
  onCompact: () => void;
}

const GOAL_PLACEHOLDER = "描述你的目标，定义可衡量的成果，以获得最佳效果";

/** 下拉里的一项：命令，或者 /model、/effort 后面的可选值。 */
interface Choice {
  key: string;
  label: string;
  desc: string;
  group: string;
  run: () => void;
  /** @ 提及：名字换颜色 / 字体，前面一个状态点。 */
  labelColor?: string;
  labelClassName?: string;
  dot?: string;
}

const chip = "flex h-7 items-center gap-1 rounded-full bg-[#f5f5f7] px-2.5 text-xs font-medium text-ink-3 hover:bg-[#ececf0]";

/** 切走再回来时留着没发出去的草稿（按网关 + 会话）。图默认不带走。 */
const drafts = new Map<string, string>();
/** 新对话页 `draftScope` 才记图：换项目 / 预设时会话 id 会变。 */
const imageDrafts = new Map<string, ImageInput[]>();
/** 发出去之后卸页前先忘掉，免得 cleanup 把刚发的字又写回 `new-chat`。 */
const forgotten = new Set<string>();

function draftKeyOf(gw: string, scope: string) {
  return `${gw}\n${scope}`;
}

/** 这个 scope 的草稿卸载时改存到另一台网关下（新对话页换计算机：字和图跟过去）。 */
const carried = new Map<string, string>();

export function carryDraft(fromGw: string, toGw: string, scope: string) {
  if (fromGw !== toGw) carried.set(draftKeyOf(fromGw, scope), draftKeyOf(toGw, scope));
}

/** 发出去成功：清掉这个 scope 的草稿，卸载时也不再写回。 */
export function forgetDraft(gw: string, scope: string) {
  const id = draftKeyOf(gw, scope);
  drafts.delete(id);
  imageDrafts.delete(id);
  forgotten.add(id);
}

export function Composer({
  threadId,
  settings,
  running,
  stopping,
  draftScope,
  ...on
}: {
  threadId: string;
  settings: ComposerSettings;
  running: boolean;
  stopping: boolean;
  /** 草稿不跟会话 id（新对话页换项目 / 预设时会话会换，字和图还要留着）。 */
  draftScope?: string;
} & ComposerActions) {
  const store = useDockStore();
  const composerItems = useComposerItems();
  const composerInputs = useComposerInputs();
  const threadWatchers = useThreadWatchers();
  const gw = useGatewayId();
  const draftId = `${gw}\n${draftScope ?? threadId}`;
  const [text, setText] = useState(() => drafts.get(draftId) ?? "");
  const textRef = useRef(text);
  textRef.current = text;
  const [images, setImages] = useState<ImageInput[]>(() => (draftScope ? (imageDrafts.get(draftId) ?? []) : []));
  const imagesRef = useRef(images);
  imagesRef.current = images;
  const draftKey = useRef(draftId);
  if (draftKey.current !== draftId) {
    drafts.set(draftKey.current, textRef.current);
    if (draftScope) imageDrafts.set(draftKey.current, imagesRef.current);
    draftKey.current = draftId;
    setText(drafts.get(draftId) ?? "");
    if (draftScope) setImages(imageDrafts.get(draftId) ?? []);
  }
  useEffect(
    () => () => {
      if (forgotten.delete(draftId)) return;
      const to = carried.get(draftId);
      if (to) {
        carried.delete(draftId);
        drafts.delete(draftId);
        imageDrafts.delete(draftId);
        if (textRef.current) drafts.set(to, textRef.current);
        if (draftScope && imagesRef.current.length) imageDrafts.set(to, imagesRef.current);
        return;
      }
      drafts.set(draftId, textRef.current);
      if (draftScope) imageDrafts.set(draftId, imagesRef.current);
    },
    [draftId, draftScope],
  );
  const [focused, setFocused] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [busy, setBusy] = useState(false);
  // 命令结果 / 图片出错：浮在输入框上方的一张卡（不挤输入框）。短回执几秒后自己收起。
  const [notice, setNotice] = useState<{ title: string; body: string } | null>(null);
  const noticeRef = useRef<HTMLDivElement>(null);
  const itemRefs = useRef<(HTMLButtonElement | null)[]>([]);
  const [preview, setPreview] = useState<ImageInput | null>(null);
  const [commands, setCommands] = useState<SlashCommand[] | null>(null);
  const [pick, setPick] = useState(0);
  const [slashClosed, setSlashClosed] = useState(false);
  // 「目标」胶囊开着：这一条发出去就立成目标。
  const [goalArmed, setGoalArmed] = useState(false);
  const [contextOpen, setContextOpen] = useState(false);
  const ref = useRef<HTMLTextAreaElement>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  // 输入框下方的空位：输入源功能（语音输入）往里画东西，空着时不占地方。
  const [below, setBelow] = useState<HTMLDivElement | null>(null);
  const mirrorRef = useRef<HTMLDivElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  // 当前模型是不是走订阅通道（`auth = "chatgpt"`）。是就标出「Using ChatGPT plan」（官方 UI 规范）。
  const planModel = settings.models.find((m) => m.id === settings.modelId && m.authProvider);
  // 查得到额度的（Grok）：标识换成剩余额度的小圆环；查不了的（ChatGPT）照旧「Using … plan」。
  const planProvider = planModel?.authProvider ?? null;
  const planUsage = usePlanUsage(planProvider);
  // 一轮跑完：额度多半变了，重查一次（最短间隔由 planUsage 管）。
  const wasRunning = useRef(running);
  useEffect(() => {
    if (wasRunning.current && !running && planProvider) void refreshPlanUsage(planProvider);
    wasRunning.current = running;
  }, [running, planProvider]);

  // 别的面板填进来的话（如浏览器面板的示例）：换掉当前草稿并聚焦，不发送。
  useEffect(
    () =>
      store.onFill(threadId, (t, mode, imgs) => {
        setText((cur) => {
          const next = mode === "append" && cur.trim() ? `${cur.replace(/\s*$/, " ")}${t}` : t;
          textRef.current = next;
          return next;
        });
        if (imgs) {
          imagesRef.current = imgs;
          setImages(imgs);
        }
        ref.current?.focus();
      }),
    [threadId],
  );

  // 给输入源功能（features/registry 的 registerComposerInput）读写这里的字。
  const editor = useMemo<ComposerEditor>(
    () => ({
      read: () => {
        const el = ref.current;
        const cur = textRef.current;
        return { text: cur, start: el?.selectionStart ?? cur.length, end: el?.selectionEnd ?? cur.length };
      },
      write: (next, caret) => {
        textRef.current = next;
        setText(next);
        window.requestAnimationFrame(() => {
          const el = ref.current;
          if (el && document.activeElement === el) el.setSelectionRange(caret, caret);
        });
      },
      focus: () => ref.current?.focus(),
      root: () => rootRef.current,
      textarea: () => ref.current,
    }),
    [],
  );

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, MAX_HEIGHT)}px`;
  }, [text]);

  // 「/」开头、还没敲空格：按前缀（再按包含）筛命令。
  const slashQuery = /^\/[^\s]*$/.test(text) ? text.slice(1).toLowerCase() : null;
  // 「/model 」「/effort 」后面：直接列可选的模型 / 档位，选了就切（和右下角菜单同一个接口）。
  const argMatch = /^\/(model|effort)\s+(\S*)$/.exec(text);
  // 「@xxx」在末尾（行首或空格后）：外面给了提及（Spatial Workspace 的画布会话）就列出来补全。
  const mentions = useContext(ComposerMentionsContext);
  const atMatch = mentions && slashQuery === null && !argMatch ? /(^|\s)@([^\s@]*)$/.exec(text) : null;
  // 外面（快捷提及条）插进来的提及：插在光标处，前后补空格。
  useEffect(
    () =>
      mentions?.subscribe?.((key) => {
        const label = mentions.items().find((m) => m.key === key)?.label;
        const el = ref.current;
        if (!label) return;
        const cur = textRef.current;
        const at = el && document.activeElement === el ? el.selectionStart : cur.length;
        const before = cur.slice(0, at);
        const after = cur.slice(at);
        const lead = before && !/\s$/.test(before) ? " " : "";
        const tail = after && /^\s/.test(after) ? "" : " ";
        const next = `${before}${lead}${label}${tail}${after}`;
        textRef.current = next;
        setText(next);
        const caret = before.length + lead.length + label.length + tail.length;
        window.requestAnimationFrame(() => {
          el?.focus();
          el?.setSelectionRange(caret, caret);
        });
      }),
    [mentions],
  );
  const mentionHits = mentions ? findMentions(text, mentions.items()) : [];
  useEffect(() => {
    if (slashQuery !== null && !commands) on.loadSlash().then(setCommands, () => setCommands([]));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [slashQuery !== null]);

  const finish = (message: string) => {
    setText("");
    setNotice({ title: "", body: message });
  };
  let choices: Choice[] = [];
  if (argMatch) {
    const q = argMatch[2].toLowerCase();
    choices =
      argMatch[1] === "model"
        ? settings.models
            .filter((m) => `${m.id} ${m.label}`.toLowerCase().includes(q))
            .map((m) => ({
              key: m.id,
              label: m.label,
              desc: m.id === settings.modelId ? "当前" : m.id === m.label ? "" : m.id,
              group: "切换模型",
              run: () => {
                on.onSetModel(m.id);
                finish(`已切换到 ${m.label}`);
              },
            }))
        : settings.reasoningOptions
            .filter((e) => e.includes(q) || (EFFORT[e] ?? "").includes(q))
            .map((e) => ({
              key: e,
              label: EFFORT[e] ?? e,
              desc: e === settings.reasoning ? `${e} · 当前` : e,
              group: "推理强度",
              run: () => {
                on.onSetReasoning(e);
                finish(`推理强度：${EFFORT[e] ?? e}`);
              },
            }));
  } else if (atMatch && mentions) {
    const q = atMatch[2].toLowerCase();
    const rest = text.slice(0, atMatch.index + atMatch[1].length).trimEnd();
    choices = mentions
      .items()
      .filter((m) => `${m.label} ${m.desc}`.toLowerCase().includes(q))
      .map((m) => ({
        key: m.key,
        label: m.label,
        desc: m.desc,
        group: mentions.group,
        labelColor: m.labelColor,
        labelClassName: m.labelClassName,
        dot: m.dot,
        // 名字留在输入框里（高亮），发送时再按它发过去；不跳到那个会话。
        run: () => {
          const next = `${rest}${rest && !/\s$/.test(rest) ? " " : ""}${m.label} `;
          setText(next);
          setSlashClosed(true);
          ref.current?.focus();
        },
      }));
  } else if (slashQuery !== null && commands) {
    const hit = [
      ...commands.filter((c) => c.name.startsWith(slashQuery)),
      ...commands.filter((c) => !c.name.startsWith(slashQuery) && c.name.includes(slashQuery)),
    ];
    // 命令在前，技能 / 工作流在后，各自保持 Dock 给的顺序。
    choices = [...hit.filter((c) => c.kind === "command"), ...hit.filter((c) => c.kind !== "command")].map((c) => ({
      key: c.name,
      label: c.display,
      desc: c.description,
      group: c.kind === "command" ? "命令" : "技能与工作流",
      run: () => complete(c),
    }));
  }
  const slashOpen = choices.length > 0 && !slashClosed;
  useEffect(() => {
    setPick(0);
    setSlashClosed(false);
  }, [slashQuery, argMatch?.[0], atMatch?.[0]]);
  useEffect(() => {
    if (slashOpen) itemRefs.current[pick]?.scrollIntoView({ block: "nearest" });
  }, [pick, slashOpen]);

  // 浮卡：Esc / 点外面收起；短回执（没标题、一行话）三秒后自己收。
  useEffect(() => {
    if (!notice) return;
    const onKey = (e: globalThis.KeyboardEvent) => e.key === "Escape" && setNotice(null);
    const onDown = (e: MouseEvent) => !noticeRef.current?.contains(e.target as Node) && setNotice(null);
    window.addEventListener("keydown", onKey);
    window.addEventListener("mousedown", onDown);
    const short = !notice.title && notice.body.length <= 60 && !notice.body.includes("\n");
    const timer = short ? window.setTimeout(() => setNotice(null), 3000) : undefined;
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("mousedown", onDown);
      window.clearTimeout(timer);
    };
  }, [notice]);

  const addFiles = async (files: Iterable<File>) => {
    const list = [...files].filter((f) => f.type.startsWith("image/"));
    if (list.length === 0) return;
    const room = MAX_IMAGES - images.length;
    if (room <= 0) {
      setNotice({ title: "", body: `一条消息最多带 ${MAX_IMAGES} 张图。` });
      return;
    }
    const added: ImageInput[] = [];
    for (const f of list.slice(0, room)) {
      try {
        added.push(await prepareImage(f));
      } catch (e) {
        setNotice({ title: "", body: e instanceof Error ? e.message : String(e) });
      }
    }
    if (list.length > room) setNotice({ title: "", body: `一条消息最多带 ${MAX_IMAGES} 张图，多出来的没加。` });
    setImages((prev) => [...prev, ...added].slice(0, MAX_IMAGES));
  };

  const complete = (c: SlashCommand) => {
    if (c.name === "goal" || c.name === "context") {
      // 在下拉里选中：直接开胶囊 / 开详情，不用再敲回车。
      void submit(`/${c.name}`, "auto");
    } else if (c.name === "model" || c.name === "effort") {
      // 接着列可选项（上面的 argMatch），不关下拉。
      setText(`/${c.name} `);
      ref.current?.focus();
    } else if (c.takesArgs) {
      setText(`/${c.name} `);
      setSlashClosed(true);
      ref.current?.focus();
    } else {
      void submit(`/${c.name}`, "auto");
    }
  };

  const submit = async (raw: string, mode: SendMode) => {
    const trimmed = raw.trim();
    if ((!trimmed && images.length === 0) || busy) return;
    // /help：下拉就是帮助，不去问 Dock（它的帮助文本混着终端专用命令）。
    if (trimmed === "/help" || trimmed === "/?") {
      setText("/");
      setSlashClosed(false);
      ref.current?.focus();
      return;
    }
    // /goal 不带目标：打开「目标」胶囊（Dock 那边只会回一段填空模板）；/context：打开上下文详情。
    if (trimmed === "/goal") {
      setText("");
      setGoalArmed(true);
      ref.current?.focus();
      return;
    }
    if (trimmed === "/context") {
      setText("");
      setContextOpen(true);
      return;
    }
    setNotice(null);
    // 消息里有提及（`@vps:s1`）：去掉提及，发到那几个会话，不发给这个输入框自己的会话。
    const hits = mentions && !goalArmed && !trimmed.startsWith("/") ? findMentions(trimmed, mentions.items()) : [];
    if (mentions && hits.length > 0) {
      const message = stripMentions(trimmed, hits);
      if (!message && images.length === 0) {
        setNotice({ title: "", body: "提及后面写上要发过去的话" });
        return;
      }
      setBusy(true);
      try {
        const failed = new Set(await mentions.send([...new Set(hits.map((h) => h.key))], message, images, mode));
        const names = (keep: boolean) => [...new Set(hits.filter((h) => failed.has(h.key) === keep).map((h) => trimmed.slice(h.start, h.end)))].join(" ");
        if (failed.size === 0) {
          setText("");
          setImages([]);
          setNotice({ title: "", body: `已发给 ${names(false)}` });
        } else if (failed.size < new Set(hits.map((h) => h.key)).size) {
          // 一部分发出去了：输入框里拿掉已经发到的那几个提及，再发只发给没成功的（不重复发）。
          setText(stripMentions(trimmed, hits.filter((h) => !failed.has(h.key))));
          setNotice({ title: "", body: `已发给 ${names(false)}；${names(true)} 没发出去，再发一次只发给它` });
        }
      } finally {
        setBusy(false);
      }
      return;
    }
    setBusy(true);
    try {
      if (goalArmed && !trimmed.startsWith("/")) {
        if (await on.onStartGoal(trimmed, images)) {
          setText("");
          setImages([]);
          setGoalArmed(false);
        }
        return;
      }
      // 斜杠命令整行交给 Dock；带着图的消息不当命令。
      if (trimmed.startsWith("/") && images.length === 0) {
        const r = await on.onSlash(trimmed);
        if (!r) return;
        if (r.kind === "filled") {
          setText(r.fill);
          ref.current?.focus();
          return;
        }
        if (r.kind === "openSlot") on.onOpenSlot?.(r.slot);
        if (r.kind === "notice") setNotice({ title: r.title, body: r.body });
        if (r.kind !== "passthrough") {
          setText("");
          return;
        }
      }
      if (await on.onSend(trimmed, images, mode)) {
        setText("");
        setImages([]);
      }
    } finally {
      setBusy(false);
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (imeComposing(e)) return;
    if (slashOpen) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        setPick((p) => (p + step + choices.length) % choices.length);
        return;
      }
      if (e.key === "Tab" || (e.key === "Enter" && !e.shiftKey)) {
        e.preventDefault();
        choices[pick]?.run();
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setSlashClosed(true);
        return;
      }
    }
    // 空着按退格：收起「目标」胶囊（和删掉一个标签一样）。
    if (e.key === "Backspace" && goalArmed && !text && images.length === 0) {
      e.preventDefault();
      setGoalArmed(false);
      return;
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void submit(text, running && (e.metaKey || e.ctrlKey) ? "stop" : "auto");
    }
  };

  const onPaste = (e: ClipboardEvent<HTMLTextAreaElement>) => {
    const files = [...e.clipboardData.files].filter((f) => f.type.startsWith("image/"));
    if (files.length === 0) return;
    e.preventDefault();
    void addFiles(files);
  };

  const onDrop = (e: DragEvent<HTMLDivElement>) => {
    e.preventDefault();
    setDragging(false);
    void addFiles(e.dataTransfer.files);
  };

  const approval = APPROVAL.find((a) => a.id === settings.approval) ?? APPROVAL[0];
  // 已经有进行中 / 暂停的目标：目标条在上面管它，胶囊不再出现。
  const hasGoal = settings.goal !== null && settings.goal.status !== "completed";
  const canSend = (!!text.trim() || images.length > 0) && !busy;

  return (
    <>
    <div
      ref={rootRef}
      // @container：分屏时输入框窄，底栏按自身宽度收起文字（审批只留图标、「推理」前缀、模型名截短）。
      onDragOver={(e) => {
        if (![...e.dataTransfer.types].includes("Files")) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && setDragging(false)}
      onDrop={onDrop}
      data-composer
      className={`glass-card @container relative mx-4 mb-3 flex shrink-0 flex-col gap-3 rounded-[22px] border bg-white px-4 pb-3 pt-3.5 transition-[box-shadow,border-color,transform] duration-[var(--dur-base)] ease-[var(--ease-out)] ${
        dragging
          ? "border-accent shadow-[0_0_0_3px_rgba(10,132,255,0.15)]"
          : focused
            ? "-translate-y-0.5 border-[#d1d1d6] shadow-[0px_10px_32px_rgba(0,0,0,0.13)]"
            : "border-line-strong shadow-[0px_8px_28px_rgba(0,0,0,0.1)]"
      }`}
    >
      {slashOpen ? (
        <div
          role="listbox"
          aria-label={atMatch ? "提及会话" : "斜杠命令"}
          data-composer-menu
          className="glass-popover pop-in thin-scroll absolute inset-x-0 bottom-[calc(100%+8px)] z-20 flex max-h-80 flex-col overflow-y-auto rounded-[14px] border border-line-strong bg-white/95 p-1.5 shadow-[0px_8px_28px_rgba(0,0,0,0.12)] backdrop-blur-xl"
          style={{ transformOrigin: "bottom left" }}
        >
          {choices.map((c, i) => (
            <div key={`${c.group}:${c.key}`} className="flex flex-col">
              {(i === 0 || choices[i - 1].group !== c.group) && (
                <div data-composer-group className="px-2.5 pb-1 pt-1.5 text-[11px] font-semibold text-ink-4">
                  {c.group}
                </div>
              )}
              <button
                ref={(el) => {
                  itemRefs.current[i] = el;
                }}
                type="button"
                role="option"
                aria-selected={i === pick}
                onMouseEnter={() => setPick(i)}
                onMouseDown={(e) => e.preventDefault()}
                onClick={c.run}
                data-composer-option
                className={`flex items-baseline gap-3 rounded-lg px-2.5 py-1.5 text-left ${i === pick ? "bg-[#0a84ff14]" : ""}`}
              >
                {c.dot && <span className="size-1.5 shrink-0 self-center rounded-full" style={{ background: c.dot }} />}
                <span
                  data-composer-label
                  className={`shrink-0 ${c.labelClassName ?? "font-mono text-[13px] text-ink"}`}
                  style={c.labelColor ? { color: c.labelColor } : undefined}
                >
                  {c.label}
                </span>
                <span className="min-w-0 truncate text-xs text-ink-4">{c.desc}</span>
              </button>
            </div>
          ))}
          <div className="glass-popover-fill sticky -bottom-1.5 bg-white/95 px-2.5 pb-0.5 pt-1.5 text-[11px] text-ink-5">
            ↑↓ 选择 · Tab / Enter {argMatch ? "确定" : "补全"} · Esc 收起
          </div>
        </div>
      ) : (
        notice && (
          <div
            ref={noticeRef}
            role="status"
            data-composer-notice
            className="glass-popover pop-in absolute inset-x-0 bottom-[calc(100%+8px)] z-20 flex items-start gap-2 rounded-[14px] border border-line-strong bg-white/95 px-3.5 py-2.5 shadow-[0px_8px_28px_rgba(0,0,0,0.12)] backdrop-blur-xl"
            style={{ transformOrigin: "bottom left" }}
          >
            <div className="flex min-w-0 flex-1 flex-col gap-1">
              {notice.title && <span className="text-xs font-semibold text-ink">{notice.title}</span>}
              <span className="thin-scroll max-h-60 overflow-y-auto whitespace-pre-wrap break-words text-[13px] leading-[1.55] text-ink-2 select-text">
                {notice.body}
              </span>
            </div>
            <button
              type="button"
              title="收起 Esc"
              onClick={() => setNotice(null)}
              className="motion-colors flex size-5 shrink-0 items-center justify-center rounded text-ink-4 hover:bg-hover hover:text-ink"
            >
              <X size={12} />
            </button>
          </div>
        )
      )}

      {images.length > 0 && (
        <div className="flex items-center gap-3 pt-0.5">
          {images.map((img) => (
            <div key={img.url} className="pop-in relative size-14 shrink-0">
              <button
                type="button"
                title={describeImage(img)}
                onClick={() => setPreview(img)}
                className="size-full overflow-hidden rounded-md border border-line-strong bg-fill"
              >
                <img src={img.url} alt="" className="size-full object-cover" />
              </button>
              <button
                type="button"
                title="移除"
                onClick={() => setImages((prev) => prev.filter((x) => x !== img))}
                className="absolute -right-1.5 -top-1.5 flex size-4 items-center justify-center rounded-full bg-ink text-white shadow"
              >
                <X size={10} strokeWidth={2.5} />
              </button>
            </div>
          ))}
        </div>
      )}

      <div className="relative flex min-w-0 flex-col">
      {/* 提及高亮：textarea 画不了局部样式，下面垫一层同排版的镜像，字透明、只画提及的底色；
          上面的 textarea 照常显示字和光标。滚动跟着 textarea。 */}
      {mentionHits.length > 0 && (
        <div
          ref={mirrorRef}
          aria-hidden
          className="thin-scroll pointer-events-none absolute inset-0 overflow-hidden whitespace-pre-wrap break-words text-[length:var(--composer-text,15px)] leading-snug text-transparent [scrollbar-gutter:stable]"
        >
          {mentionHits.map((h, i) => (
            <Fragment key={`${h.start}`}>
              {text.slice(i === 0 ? 0 : mentionHits[i - 1].end, h.start)}
              <mark
                data-composer-mention
                className="rounded-[4px] text-transparent"
                style={{
                  background: withAlpha(h.color ?? "#0a84ff", "24"),
                  boxShadow: `0 0 0 2px ${withAlpha(h.color ?? "#0a84ff", "24")}`,
                }}
              >
                {text.slice(h.start, h.end)}
              </mark>
            </Fragment>
          ))}
          {text.slice(mentionHits[mentionHits.length - 1].end)}
          {/* 末尾换行时镜像要多一行高，和 textarea 对齐。 */}
          {"\u200b"}
        </div>
      )}
      <textarea
        ref={ref}
        rows={1}
        value={text}
        placeholder={
          goalArmed
            ? GOAL_PLACEHOLDER
            : running
              ? "追加指令：Enter 本轮结束后发送，⌘Enter 打断并立即发送"
              : "随心输入，/ 看命令，可粘贴图片"
        }
        onChange={(e) => setText(e.target.value)}
        onKeyDown={onKeyDown}
        onPaste={onPaste}
        onScroll={(e) => {
          if (mirrorRef.current) mirrorRef.current.scrollTop = e.currentTarget.scrollTop;
        }}
        onFocus={() => setFocused(true)}
        onBlur={() => setFocused(false)}
        // 有提及高亮（Spatial）时两边都留出同样的滚动条位置：出现滚动条时可视宽度一样，高亮不错位。
        className={`thin-scroll relative min-w-0 resize-none bg-transparent text-[length:var(--composer-text,15px)] leading-snug text-ink outline-none placeholder:text-ink-5 select-text ${
          mentions ? "[scrollbar-gutter:stable]" : ""
        }`}
      />
      </div>
      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-1.5">
          <button
            type="button"
            title={`添加图片（最多 ${MAX_IMAGES} 张，也可以粘贴或拖进来）`}
            onClick={() => fileRef.current?.click()}
            disabled={images.length >= MAX_IMAGES}
            className="motion-colors flex size-7 shrink-0 items-center justify-center rounded-full bg-[#f5f5f7] text-ink-3 hover:bg-[#ececf0] disabled:opacity-40"
          >
            <Plus size={14} />
          </button>
          <input
            ref={fileRef}
            type="file"
            accept="image/*"
            multiple
            hidden
            onChange={(e) => {
              if (e.target.files) void addFiles(e.target.files);
              e.target.value = "";
            }}
          />
          <MenuButton
            title="审批模式（只改这个会话）"
            align="left"
            header="审批模式"
            options={APPROVAL}
            value={approval.id}
            onPick={on.onSetApproval}
            className={`${chip} gap-1.5`}
            trigger={
              <>
                <Hand size={14} strokeWidth={1.5} />
                <span className="hidden @[36rem]:inline">{approval.label}</span>
                <ChevronDown size={11} className="text-ink-4" />
              </>
            }
          />
          {(goalArmed || !hasGoal) && (
            <button
              type="button"
              aria-pressed={goalArmed}
              title={goalArmed ? "这一条发出去就立成目标，一直做到完成（点一下取消）" : "目标：设一个目标，一直做到完成为止"}
              onClick={() => {
                setGoalArmed((v) => !v);
                ref.current?.focus();
              }}
              className={`motion-colors flex h-7 items-center gap-1.5 rounded-full px-2.5 text-xs font-medium ${
                goalArmed ? "bg-[#0a84ff1a] text-accent hover:bg-[#0a84ff26]" : "bg-[#f5f5f7] text-ink-3 hover:bg-[#ececf0]"
              }`}
            >
              <Goal size={14} strokeWidth={1.75} />
              <span className="hidden @[36rem]:inline">目标</span>
            </button>
          )}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {/* 功能登记的工具栏小部件（插件状态项），见 features/registry.ts。 */}
          {composerItems.map((Item, i) => (
            <Item key={i} threadId={threadId} />
          ))}
          {/* 跟着这个会话、不画东西的功能（见 registerThreadWatcher）。 */}
          {threadWatchers.map((Watcher, i) => (
            <Watcher key={`w${i}`} threadId={threadId} />
          ))}
          <ContextRing
            usage={settings.context}
            open={contextOpen}
            onOpenChange={setContextOpen}
            load={on.loadContext}
            onCompact={on.onCompact}
          />
          {settings.models.length > 0 && (
            <MenuButton
              title="模型（只改这个会话）"
              header="模型"
              options={settings.models.map((m) => ({ id: m.id, label: m.label }))}
              value={settings.modelId}
              onPick={on.onSetModel}
              className={chip}
              trigger={
                <>
                  <span className="max-w-[110px] truncate @[36rem]:max-w-[180px]">{settings.model || "模型"}</span>
                  <ChevronDown size={11} className="text-ink-4" />
                </>
              }
            />
          )}
          {/* 查得到额度：剩余额度圆环，点开是详情卡。 */}
          {planModel && planProvider && planUsage.usage && (
            <PlanUsageBadge provider={planProvider} providerName={planName(planProvider)} state={planUsage} />
          )}
          {/* 走订阅通道的模型：标出「Using … plan」；有用量页的（ChatGPT）点它打开（Manage usage）。 */}
          {planModel && !planUsage.usage && (
            <button
              type="button"
              title={`请求用的是 ${planName(planModel.authProvider)} 套餐额度${
                usageUrl(planModel.authProvider) ? " · Manage usage" : ""
              }`}
              className="flex h-7 shrink-0 items-center gap-1 rounded-full bg-[#f5f5f7] px-2.5 text-xs font-medium text-ink-3 hover:bg-[#ececf0]"
              onClick={() => {
                const url = usageUrl(planModel.authProvider);
                if (url) void openUrl(url).catch(() => window.open(url, "_blank", "noopener"));
              }}
            >
              <span className="hidden @[30rem]:inline">Using {planName(planModel.authProvider)} plan</span>
              <span className="@[30rem]:hidden">套餐</span>
            </button>
          )}
          {settings.reasoningOptions.length > 0 && (
            <MenuButton
              title="推理强度（只改这个会话）"
              header="推理强度"
              options={settings.reasoningOptions.map((e) => ({ id: e, label: EFFORT[e] ?? e, hint: e }))}
              value={settings.reasoning}
              onPick={on.onSetReasoning}
              className={chip}
              trigger={
                <>
                  <span className="hidden font-normal text-ink-4 @[30rem]:inline">推理</span>
                  {EFFORT[settings.reasoning] ?? settings.reasoning}
                  <ChevronDown size={11} className="text-ink-4" />
                </>
              }
            />
          )}
          {/* 输入源（语音输入），见 features/registry.ts 的 registerComposerInput。 */}
          {composerInputs.length > 0 ? (
            composerInputs.map((Input, i) => <Input key={`in${i}`} threadId={threadId} editor={editor} below={below} />)
          ) : (
            <button
              type="button"
              title={`语音输入 · ${COMING_SOON}`}
              className="motion-colors flex size-7 shrink-0 items-center justify-center rounded-full bg-[#f5f5f7] text-ink-3 hover:bg-[#ececf0]"
            >
              <Mic size={14} />
            </button>
          )}
          {running && !canSend ? (
            <button
              type="button"
              title={stopping ? "正在停止…" : "停止本轮"}
              aria-label="停止"
              onClick={on.onStop}
              disabled={stopping}
              className="pop-in flex size-8 shrink-0 items-center justify-center rounded-full bg-ink transition-[transform,opacity] active:scale-90 disabled:opacity-40"
            >
              {/* 正在停止时里面的方块脉冲；写在按钮上会被 pop-in 的 animation 盖掉。 */}
              <span className={`size-2.5 rounded-[2px] bg-white ${stopping ? "animate-pulse" : ""}`} />
            </button>
          ) : (
            <>
              <button
                type="button"
                title={running ? "排队 Enter：本轮结束后发送（排队条上可改插话）· ⌘Enter 停止并发送" : "发送 Enter"}
                aria-label={running ? "排队" : "发送"}
                onClick={() => void submit(text, "auto")}
                disabled={!canSend}
                data-composer-send
                className="flex size-8 shrink-0 items-center justify-center rounded-full bg-ink text-white transition-[background-color,transform] duration-[var(--dur-fast)] active:scale-90 disabled:bg-ink-5"
              >
                <ArrowUp size={16} strokeWidth={2.25} />
              </button>
            </>
          )}
        </div>
      </div>
      {preview && <ImageViewer url={preview.url} caption={describeImage(preview)} onClose={() => setPreview(null)} />}
    </div>
    {/* 输入框下方的空位（语音输入的字符柱画在这，见 registerComposerInput）；空着不占地方。 */}
    <div ref={setBelow} className="mx-4 shrink-0 empty:hidden" />
    </>
  );
}
