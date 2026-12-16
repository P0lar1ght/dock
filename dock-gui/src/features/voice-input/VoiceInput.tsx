// 语音输入：输入框发送键左边的麦克风。点一下（或 ⌥⌘V，设置里可改）开始，本机听写助手边听边识别；
// 再点一下 / 再按一次结束（把最后一段识别完），Esc 取消（输入框回到开始前）。只填进输入框，不自动发送。
// 录音时输入框下方展开字符柱（GlyphColumns），跟着声音起伏；识别出的新字从最高的列顶吐出来，
// 飞进输入框里它该在的位置（flight.ts），落地时才真正写进输入框。系统设了「减弱动态效果」就不飞、直接写。
// 录音中自己改了输入框（打字、发出去了）：不再往里写，停掉这一路，字照你改的留着。

import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { createPortal } from "react-dom";
import { AudioLines, LoaderCircle, Mic } from "lucide-react";
import { useDarkTheme, usePrefs } from "../../dock/prefs";
import { errorText } from "../../dock/settingsApi";
import { bindingOf, keycaps, matches } from "../../dock/shortcuts";
import { useFeatureHost, type ComposerEditor, type ComposerInputProps } from "../registry";
import { cancelDictation, dictationAvailable, startDictation, stopDictation, type DictationEvent } from "./bridge";
import { caretLanding } from "./caret";
import { clearFlights, launch } from "./flight";
import { GLYPH_PX, GlyphColumns, type ColumnsHandle, type StripMode } from "./GlyphColumns";
import { LevelFeed } from "./levels";

type Phase = "idle" | "starting" | "listening" | "stopping";

interface Session {
  id: number | null;
  /** 开始时的输入框：Esc 取消回到这里。 */
  original: { text: string; start: number; end: number };
  /** 识别的字插在 prefix 和 suffix 之间（开始时选中的字被换掉）。 */
  prefix: string;
  suffix: string;
  /** 上一次写进去的整段：对不上就是用户自己改过了。 */
  written: string;
  /** 不再往输入框里写（用户改过 / 取消了）。 */
  detached: boolean;
  /** 已经飞过的字数：只飞往后长出来的那截，前面改字（识别结果修正）原地换，不重飞。 */
  flown: number;
  /** 每次识别结果一个序号；落地时只写比已写的新的。 */
  seq: number;
  writtenSeq: number;
  /** 最后一批字什么时候落地（performance.now()）：写入按这个排队，不抢在飞着的字前面。 */
  landAt: number;
  timers: number[];
  stopTimer?: number;
  /** 助手说过 done / error：退出时就不再报「意外结束」。 */
  settled: boolean;
}

/** 结束后最多等这么久收尾，还没完就直接结束。 */
const STOP_TIMEOUT_MS = 8000;
const CLOSE_MS = 260;
const STRIP_HEIGHT = 64;
/** 一个字飞多久、一串字错开多少（毫秒）。 */
const FLIGHT_MS = 520;
const STAGGER_MS = 45;
/** 一次最多飞几个字（多出来的照样写进去，只是不飞）。 */
const MAX_FLYERS = 10;

const reducedMotion = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** 识别结果整理一下：全角标点前面不留空格（「结果 ，」→「结果，」）。 */
const tidy = (text: string) => text.replace(/\s+([，。！？、；：」』）])/g, "$1");

/** 输入框刚失焦多久以内点麦克风，还算「在输入框里接着说」（毫秒）。 */
const RECENT_FOCUS_MS = 1500;

/** 英文 / 数字接英文 / 数字时中间补个空格。 */
const leadFor = (prefix: string, spoken: string) => (/[A-Za-z0-9]$/.test(prefix) && /^[A-Za-z0-9]/.test(spoken) ? " " : "");

export function VoiceInput({ threadId, editor, below }: ComposerInputProps) {
  usePrefs(); // 改了快捷键，提示跟着换
  const dark = useDarkTheme();
  const host = useFeatureHost();
  const [phase, setPhase] = useState<Phase>("idle");
  const [status, setStatus] = useState<string | null>(null);
  const [closing, setClosing] = useState(false);
  const feed = useMemo(() => new LevelFeed(), []);
  const session = useRef<Session | null>(null);
  const columns = useRef<ColumnsHandle | null>(null);
  const darkRef = useRef(dark);
  darkRef.current = dark;
  // 输入框上次失焦的时间：点麦克风会让它失焦，刚失焦的还按光标位置插。
  const lastBlur = useRef(Number.NEGATIVE_INFINITY);
  useEffect(() => {
    const ta = editor.textarea();
    if (!ta) return;
    const onBlur = () => (lastBlur.current = performance.now());
    ta.addEventListener("blur", onBlur);
    return () => ta.removeEventListener("blur", onBlur);
  }, [editor]);

  const finish = useCallback((s: Session) => {
    if (session.current !== s) return;
    window.clearTimeout(s.stopTimer);
    session.current = null;
    setPhase("idle");
    setStatus(null);
    setClosing(true);
    window.setTimeout(() => setClosing(false), CLOSE_MS);
  }, []);

  /** 把这一段识别结果写进输入框（用户改过就不写了，停掉这一路）。 */
  const write = useCallback(
    (s: Session, spoken: string) => {
      if (s.detached) return;
      if (editor.read().text !== s.written) {
        s.detached = true;
        if (s.id !== null) void cancelDictation(s.id);
        return;
      }
      const lead = leadFor(s.prefix, spoken);
      const next = `${s.prefix}${lead}${spoken}${s.suffix}`;
      s.written = next;
      editor.write(next, s.prefix.length + lead.length + spoken.length);
    },
    [editor],
  );

  /** 新的识别结果：多出来的字从列顶飞进输入框，落地时再写进去。 */
  const deliver = useCallback(
    (s: Session, spoken: string) => {
      if (s.detached) return;
      const seq = ++s.seq;
      const ta = editor.textarea();
      const from = columns.current?.peak() ?? null;
      let flight = 0;
      if (!reducedMotion() && ta && from) {
        // 只飞往后长出来的那截（落在代理对中间就往前让一位）。
        let from0 = Math.min(s.flown, spoken.length);
        if (from0 > 0 && /[\uD800-\uDBFF]/.test(spoken[from0 - 1])) from0--;
        const lead = leadFor(s.prefix, spoken);
        const future = `${s.prefix}${lead}${spoken}${s.suffix}`;
        const base = s.prefix.length + lead.length;
        const fresh: { char: string; index: number }[] = [];
        let index = base + from0;
        for (const char of spoken.slice(from0)) {
          if (char.trim()) fresh.push({ char, index });
          index += char.length;
        }
        const flying = fresh.slice(-MAX_FLYERS);
        const zoom = ta.offsetWidth > 0 ? ta.getBoundingClientRect().width / ta.offsetWidth : 1;
        flying.forEach(({ char, index }, k) => {
          const to = caretLanding(ta, future, index);
          // 每个字各挑一个列顶起飞，一串字不都从同一个点出来。
          const origin = k === 0 ? from : (columns.current?.peak() ?? from);
          if (to) launch(char, origin, to, { delay: k * STAGGER_MS, duration: FLIGHT_MS, dark: darkRef.current, startSize: GLYPH_PX * zoom });
        });
        if (flying.length > 0) flight = FLIGHT_MS + STAGGER_MS * (flying.length - 1);
      }
      s.flown = Math.max(s.flown, spoken.length);
      // 写入排在已经飞着的字后面：后来的结果不抢先把字写出来。
      const now = performance.now();
      const at = Math.max(now + flight, s.landAt);
      s.landAt = at;
      s.timers.push(
        window.setTimeout(() => {
          if (session.current !== s || seq <= s.writtenSeq) return;
          s.writtenSeq = seq;
          write(s, spoken);
        }, at - now),
      );
    },
    [editor, write],
  );

  const onEvent = useCallback(
    (s: Session, e: DictationEvent) => {
      if (session.current !== s) return;
      switch (e.event) {
        case "ready":
          setStatus(null);
          setPhase((p) => (p === "starting" ? "listening" : p));
          break;
        case "status":
          setStatus(e.text);
          break;
        case "levels":
          feed.push(e.frames, e.hop);
          break;
        case "text":
          deliver(s, tidy(e.final + e.partial));
          break;
        case "done":
          s.settled = true;
          break;
        case "error":
          s.settled = true;
          host.toast(e.message);
          break;
        case "exit":
          // 没说 done / error 就没了：多半是被系统拦了麦克风权限，或者崩了。
          if (!s.settled && !s.detached) host.toast("语音输入意外结束：看看「系统设置 › 隐私与安全性 › 麦克风」");
          // 等最后一批字落地再收。
          window.setTimeout(() => finish(s), Math.max(0, s.landAt - performance.now()) + 30);
          break;
      }
    },
    [deliver, feed, finish, host],
  );

  const start = useCallback(async () => {
    if (session.current) return;
    // 正在输入框里（焦点在、或刚点麦克风离开）就插在光标处；不然接在最后。
    const ta = editor.textarea();
    const atCaret = !!ta && (document.activeElement === ta || performance.now() - lastBlur.current < RECENT_FOCUS_MS);
    editor.focus();
    const snapshot = editor.read();
    const original = atCaret ? snapshot : { text: snapshot.text, start: snapshot.text.length, end: snapshot.text.length };
    const s: Session = {
      id: null,
      original,
      prefix: original.text.slice(0, original.start),
      suffix: original.text.slice(original.end),
      written: original.text,
      detached: false,
      flown: 0,
      seq: 0,
      writtenSeq: 0,
      landAt: 0,
      timers: [],
      settled: false,
    };
    session.current = s;
    feed.reset();
    setClosing(false);
    setPhase("starting");
    try {
      const id = await startDictation((e) => onEvent(s, e));
      if (session.current !== s) {
        // 还没起来就被取消了。
        void cancelDictation(id);
        return;
      }
      s.id = id;
    } catch (err) {
      host.toast(errorText(err));
      finish(s);
    }
  }, [editor, feed, finish, host, onEvent]);

  /** 结束录音，把最后一段识别完。 */
  const stop = useCallback(() => {
    const s = session.current;
    if (!s) return;
    if (s.id === null) {
      finish(s);
      return;
    }
    setPhase("stopping");
    void stopDictation(s.id);
    const id = s.id;
    s.stopTimer = window.setTimeout(() => {
      if (session.current !== s) return;
      void cancelDictation(id);
      finish(s);
    }, STOP_TIMEOUT_MS);
  }, [finish]);

  /** 不要了：停掉，飞着的字收掉，输入框回到开始前（期间自己改过的就不动）。 */
  const cancel = useCallback(() => {
    const s = session.current;
    if (!s) return;
    if (s.id !== null) void cancelDictation(s.id);
    for (const t of s.timers) window.clearTimeout(t);
    clearFlights();
    if (!s.detached && editor.read().text === s.written) {
      editor.write(s.original.text, s.original.end);
    }
    s.detached = true;
    finish(s);
  }, [editor, finish]);

  const toggle = useCallback(() => {
    if (!session.current) void start();
    else if (phase !== "stopping") stop();
  }, [phase, start, stop]);

  // Esc 取消：捕获阶段先拦下，别让它再去关浮层 / 收面板。
  useEffect(() => {
    if (phase === "idle") return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.isComposing || e.keyCode === 229) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      cancel();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [phase, cancel]);

  // 换了会话 / 输入框没了：这一路直接停掉（已经写进去的字留在草稿里，不回滚）。
  useEffect(
    () => () => {
      const s = session.current;
      if (!s) return;
      s.detached = true;
      for (const t of s.timers) window.clearTimeout(t);
      clearFlights();
      if (s.id !== null) void cancelDictation(s.id);
      session.current = null;
      setPhase("idle");
    },
    [threadId],
  );

  useShortcutTarget(editor, () => session.current !== null, toggle);

  const keys = keycaps(bindingOf("voiceInput")).join("");
  const active = phase !== "idle";
  const stripMode: StripMode | null = active ? phase : closing ? "closing" : null;
  const caption =
    phase === "starting"
      ? (status ?? "正在准备…")
      : phase === "stopping"
        ? "正在收尾…"
        : `${keys ? `${keys} ` : ""}结束 · Esc 取消`;

  if (!dictationAvailable) {
    return (
      <button
        type="button"
        disabled
        title="语音输入要用 Dock 桌面 App（macOS 26+）"
        className="flex size-7 shrink-0 items-center justify-center rounded-full bg-[#f5f5f7] text-ink-3 opacity-50"
      >
        <Mic size={14} />
      </button>
    );
  }

  return (
    <>
      <button
        type="button"
        aria-pressed={active}
        aria-label={active ? "结束语音输入" : "语音输入"}
        title={active ? `结束语音输入 ${keys} · Esc 取消` : `语音输入 ${keys}`}
        onClick={toggle}
        className={`motion-colors flex size-7 shrink-0 items-center justify-center rounded-full ${
          active ? "bg-ink text-white" : "bg-[#f5f5f7] text-ink-3 hover:bg-[#ececf0]"
        }`}
      >
        {phase === "starting" || phase === "stopping" ? (
          <LoaderCircle size={14} className="animate-spin" />
        ) : active ? (
          <AudioLines size={14} />
        ) : (
          <Mic size={14} />
        )}
      </button>
      {below && stripMode && createPortal(<Strip mode={stripMode} feed={feed} caption={caption} handle={columns} />, below)}
    </>
  );
}

/** 输入框下方那条：展开 / 收起有高度过渡，右下角一行小字提示。 */
function Strip({
  mode,
  feed,
  caption,
  handle,
}: {
  mode: StripMode;
  feed: LevelFeed;
  caption: string;
  handle: RefObject<ColumnsHandle | null>;
}) {
  const [open, setOpen] = useState(false);
  const captionRef = useRef<HTMLSpanElement>(null);
  const [reserve, setReserve] = useState(0);
  useEffect(() => {
    const id = window.requestAnimationFrame(() => setOpen(mode !== "closing"));
    return () => window.cancelAnimationFrame(id);
  }, [mode]);
  useEffect(() => {
    const el = captionRef.current;
    if (el) setReserve(el.offsetWidth + 12);
  }, [caption]);
  return (
    <div
      role="status"
      aria-label={`语音输入：${caption}`}
      className="-mt-1 overflow-hidden transition-[height,margin-bottom] duration-[var(--dur-slow)] ease-[var(--ease-out)]"
      style={{ height: open ? STRIP_HEIGHT : 0, marginBottom: open ? 10 : 0 }}
    >
      <div className="relative" style={{ height: STRIP_HEIGHT }}>
        <GlyphColumns feed={feed} mode={mode} handle={handle} reserveRight={reserve} />
        <span ref={captionRef} className="absolute bottom-0.5 right-1 whitespace-nowrap text-[10.5px] text-ink-4">
          {caption}
        </span>
      </div>
    </div>
  );
}

// ---- 快捷键给哪个输入框 ----
// 同时可能挂着好几个输入框（分屏、新对话、工作区模式下被 inert 盖住的经典界面）：
// 正在录的 > 焦点所在的 > 最近用过的 > 第一个看得见、没被 inert 盖住的。

interface Target {
  editor: ComposerEditor;
  busy: () => boolean;
  toggle: () => void;
}

const targets = new Set<Target>();
let lastUsed: Target | null = null;
let listening = false;

function usable(t: Target): boolean {
  const root = t.editor.root();
  return !!root && root.isConnected && !root.closest("[inert]") && root.getClientRects().length > 0;
}

function pick(): Target | null {
  const all = [...targets];
  const focused = all.find((t) => usable(t) && t.editor.root()?.contains(document.activeElement));
  return (
    all.find((t) => t.busy()) ??
    focused ??
    (lastUsed && targets.has(lastUsed) && usable(lastUsed) ? lastUsed : null) ??
    all.find(usable) ??
    null
  );
}

function onShortcut(e: KeyboardEvent) {
  if (e.defaultPrevented || e.repeat || !matches(e, "voiceInput")) return;
  const target = pick();
  if (!target) return;
  e.preventDefault();
  target.toggle();
}

function useShortcutTarget(editor: ComposerEditor, busy: () => boolean, toggle: () => void) {
  const latest = useRef({ busy, toggle });
  latest.current = { busy, toggle };
  useEffect(() => {
    const target: Target = {
      editor,
      busy: () => latest.current.busy(),
      toggle: () => {
        lastUsed = target;
        latest.current.toggle();
      },
    };
    targets.add(target);
    if (!listening) {
      window.addEventListener("keydown", onShortcut);
      listening = true;
    }
    const root = editor.root();
    const onFocus = () => (lastUsed = target);
    root?.addEventListener("focusin", onFocus);
    return () => {
      targets.delete(target);
      if (lastUsed === target) lastUsed = null;
      root?.removeEventListener("focusin", onFocus);
    };
  }, [editor]);
}
