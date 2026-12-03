// 新对话页：打开就能输入。中间一句欢迎语，底部是输入框；输入框上面一行选在哪跑
// （「此计算机」/ 远程 Dock 的名字）和项目（可选）。不选项目 = 日常聊天，目录由 Dock 建。
// 预设在输入框里的下拉选，发第一条时才 `thread/start`，开出会话再把这一条发进去。

import { useEffect, useLayoutEffect, useRef, useState, type ClipboardEvent, type DragEvent, type KeyboardEvent } from "react";
import { ArrowUp, Check, ChevronDown, Folder, FolderOpen, Laptop, MessageCircle, Mic, Plus, Server, X } from "lucide-react";
import type { ImageInput, PresetOption } from "../model";
import { CHAT_LABEL, basename, store, type DirProject } from "../dock/store";
import { imeComposing } from "../dock/ime";
import { COMING_SOON } from "./chrome";
import { ImageViewer } from "./ImageViewer";
import { MAX_IMAGES, describeImage, prepareImage } from "./imageInput";
import { MenuButton, Popover } from "./Popover";
import { pickDirectory } from "./pickDirectory";
import { presetIcon } from "./presetIcon";
import { MARK_PATH, MARK_VIEWBOX } from "../assets/markPath";
import { COMPOSER_WIDTH } from "./Transcript";

const MAX_HEIGHT = 200;

/** 切走再回来时留着的草稿（这一页没有会话 id，只有一份）。图不带走。 */
let draft = "";

export function NewChat({
  presets,
  defaultPreset,
  chatPreset,
  projects,
  initialCwd,
  initialPreset,
  remoteName,
  canChat,
  onStart,
  onManagePresets,
}: {
  presets: PresetOption[];
  /** 选了项目时默认用的预设（品牌行 / 设置里的「默认预设」）。 */
  defaultPreset: string | null;
  /** 日常聊天默认用的预设（设置里的「日常聊天预设」，没设就同上）。 */
  chatPreset: string | null;
  /** 侧栏「项目」那一列：项目下拉从这里选。 */
  projects: DirProject[];
  /** 打开时选中的项目；`null` = 不选（日常聊天）。 */
  initialCwd: string | null;
  /** 从侧栏某个项目进来时带的预设。 */
  initialPreset: string | null;
  /** 连的是远程 Dock：「此计算机」换成它的名字。 */
  remoteName: string | null;
  /** 网关认不认日常聊天；不认就必须选项目。 */
  canChat: boolean;
  /** 开会话并发出这一条；成功回 true（页面随后切到新会话）。 */
  onStart: (cwd: string | null, presetId: string, text: string, images: ImageInput[]) => Promise<boolean>;
  /** 去「Agent 预设」整页。 */
  onManagePresets: () => void;
}) {
  const [cwd, setCwd] = useState<string | null>(initialCwd);
  const [picked, setPicked] = useState<string | null>(initialPreset);
  const [text, setText] = useState(draft);
  const [images, setImages] = useState<ImageInput[]>([]);
  const [preview, setPreview] = useState<ImageInput | null>(null);
  const [busy, setBusy] = useState(false);
  const [focused, setFocused] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ref = useRef<HTMLTextAreaElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);
  useEffect(() => {
    draft = text;
  }, [text]);
  useEffect(() => ref.current?.focus(), []);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, MAX_HEIGHT)}px`;
  }, [text]);

  // 项目层预设（`<项目>/.dock/presets`）只在那个项目里能选：选了项目就按它重列一次。
  const [scoped, setScoped] = useState<{ cwd: string; presets: PresetOption[] } | null>(null);
  useEffect(() => {
    if (!cwd) return;
    let live = true;
    store
      .presetsAt(cwd)
      .then((list) => live && setScoped({ cwd, presets: list }))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [cwd]);
  const shown = (cwd && scoped?.cwd === cwd ? scoped.presets : presets).filter((p) => p.available);
  const fallback = cwd ? defaultPreset : chatPreset;
  const presetId =
    [picked, fallback, defaultPreset].find((id) => id && shown.some((p) => p.id === id)) ?? shown[0]?.id ?? null;
  const preset = shown.find((p) => p.id === presetId) ?? null;
  const PresetIcon = presetIcon(presetId);
  // 预设的开场示例：点了填进输入框（不直接发），可以先改。
  const starters = (preset?.starters ?? []).filter((t) => t.trim());

  const project = cwd ? (projects.find((p) => p.path === cwd)?.name ?? basename(cwd)) : null;
  const needsProject = !cwd && !canChat;
  const canSend = (!!text.trim() || images.length > 0) && !!presetId && !needsProject && !busy;

  const submit = async () => {
    if (!canSend || !presetId) return;
    setBusy(true);
    setError(null);
    const ok = await onStart(cwd, presetId, text.trim(), images).catch(() => false);
    setBusy(false);
    if (ok) {
      draft = "";
      setText("");
      setImages([]);
    } else setError("没能开出会话，文字还留着，可以再发一次。");
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (imeComposing(e)) return;
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      void submit();
    }
  };

  const addFiles = async (files: Iterable<File>) => {
    const list = [...files].filter((f) => f.type.startsWith("image/"));
    const room = MAX_IMAGES - images.length;
    if (list.length === 0 || room <= 0) return;
    const added: ImageInput[] = [];
    for (const f of list.slice(0, room)) {
      try {
        added.push(await prepareImage(f));
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      }
    }
    setImages((prev) => [...prev, ...added].slice(0, MAX_IMAGES));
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

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 px-6">
        <HeroMark />
        <h1 key={project ?? "chat"} className="enter-up text-center text-[26px] font-semibold tracking-[-0.4px] text-ink">
          {project ? `在 ${project} 里做点什么？` : "想聊点什么？"}
        </h1>
        <p className="enter-fade max-w-[420px] text-center text-xs leading-[1.6] text-ink-4">
          {project
            ? "会话归到这个项目，在它的目录里读写、跑命令。"
            : canChat
              ? "不选项目就是日常聊天：适合先头脑风暴、理清需求，Dock 给它单独建一个目录。"
              : "这个 Dock 版本还不支持日常聊天，先在下面选一个项目。"}
        </p>
        {starters.length > 0 && (
          <div key={presetId} className="enter-up flex max-w-[560px] flex-wrap justify-center gap-1.5 pt-1">
            {starters.map((t, i) => (
              <button
                key={i}
                type="button"
                title="填进输入框，可以先改再发"
                onClick={() => {
                  setText(t.trim());
                  ref.current?.focus();
                }}
                className="motion-colors max-w-[360px] truncate rounded-full border border-line-strong bg-white px-3 py-1.5 text-xs text-ink-2 shadow-sm hover:border-accent hover:text-accent"
              >
                {t.trim()}
              </button>
            ))}
          </div>
        )}
      </div>

      <div className={`mx-auto flex w-full shrink-0 flex-col ${COMPOSER_WIDTH}`}>
        {/* 输入框上面那一行：在哪跑 + 项目。底下垫一块灰，输入框压在它下沿上。 */}
        <div className="glass-tile mx-7 -mb-4 flex items-center gap-1 rounded-t-[18px] bg-[#f5f5f7] px-2.5 pb-5 pt-1.5">
          <span
            title={remoteName ? `会话跑在远程 Dock「${remoteName}」上` : "会话跑在这台电脑上的 Dock 里"}
            className="flex h-7 items-center gap-1.5 px-1.5 text-[13px] font-medium text-ink-2"
          >
            {remoteName ? <Server size={14} className="text-ink-3" /> : <Laptop size={14} className="text-ink-3" />}
            <span className="max-w-[160px] truncate">{remoteName ?? "此计算机"}</span>
          </span>
          <ProjectPicker
            cwd={cwd}
            name={project}
            projects={projects}
            canChat={canChat}
            onPick={(dir) => {
              setCwd(dir);
              setError(null);
              ref.current?.focus();
            }}
          />
        </div>

        <div
          onDragOver={(e) => {
            if (![...e.dataTransfer.types].includes("Files")) return;
            e.preventDefault();
            setDragging(true);
          }}
          onDragLeave={(e) => !e.currentTarget.contains(e.relatedTarget as Node) && setDragging(false)}
          onDrop={onDrop}
          className={`glass-card relative mx-4 mb-3 flex shrink-0 flex-col gap-3 rounded-[22px] border bg-white px-4 pb-3 pt-3.5 transition-[box-shadow,border-color,transform] duration-[var(--dur-base)] ease-[var(--ease-out)] ${
            dragging
              ? "border-accent shadow-[0_0_0_3px_rgba(10,132,255,0.15)]"
              : focused
                ? "-translate-y-0.5 border-[#d1d1d6] shadow-[0px_10px_32px_rgba(0,0,0,0.13)]"
                : "border-line-strong shadow-[0px_8px_28px_rgba(0,0,0,0.1)]"
          }`}
        >
          {error && (
            <div
              role="status"
              className="glass-popover pop-in absolute inset-x-0 bottom-[calc(100%+8px)] z-20 flex items-start gap-2 rounded-[14px] border border-line-strong bg-white/95 px-3.5 py-2.5 text-[13px] text-ink-2 shadow-[0px_8px_28px_rgba(0,0,0,0.12)] backdrop-blur-xl"
            >
              <span className="min-w-0 flex-1">{error}</span>
              <button type="button" title="收起" onClick={() => setError(null)} className="text-ink-4 hover:text-ink">
                <X size={12} />
              </button>
            </div>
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

          <textarea
            ref={ref}
            rows={2}
            value={text}
            aria-label="新对话的第一条消息"
            placeholder={needsProject ? "先在上面选一个项目" : "随心输入，可粘贴图片"}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={onKeyDown}
            onPaste={onPaste}
            onFocus={() => setFocused(true)}
            onBlur={() => setFocused(false)}
            className="thin-scroll min-w-0 resize-none bg-transparent text-[15px] leading-snug text-ink outline-none placeholder:text-ink-5 select-text"
          />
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
                title="Agent 预设（创建时定下，之后不换）"
                align="left"
                header="Agent 预设"
                options={shown.map((p) => ({ id: p.id, label: p.label, icon: presetIcon(p.id) }))}
                value={presetId ?? ""}
                onPick={(id) => {
                  setPicked(id);
                  ref.current?.focus();
                }}
                className="motion-colors flex h-7 min-w-0 items-center gap-1.5 rounded-full bg-[#f5f5f7] px-2.5 text-xs font-medium text-ink-3 hover:bg-[#ececf0]"
                footer={
                  <button type="button" onClick={onManagePresets} className="text-left text-xs font-medium text-accent hover:underline">
                    管理 Agent 预设…
                  </button>
                }
                trigger={
                  <>
                    <PresetIcon size={13} strokeWidth={1.75} />
                    <span className="max-w-[140px] truncate">{preset?.label ?? "预设"}</span>
                    <ChevronDown size={11} className="text-ink-4" />
                  </>
                }
              />
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <button
                type="button"
                title={`语音输入 · ${COMING_SOON}`}
                className="motion-colors flex size-7 shrink-0 items-center justify-center rounded-full bg-[#f5f5f7] text-ink-3 hover:bg-[#ececf0]"
              >
                <Mic size={14} />
              </button>
              <button
                type="button"
                title={busy ? "正在开会话…" : "发送 Enter"}
                aria-label="发送"
                onClick={() => void submit()}
                disabled={!canSend}
                className="flex size-8 shrink-0 items-center justify-center rounded-full bg-ink text-white transition-[background-color,transform] duration-[var(--dur-fast)] active:scale-90 disabled:bg-ink-5"
              >
                {busy ? (
                  <span className="size-3.5 animate-spin rounded-full border-2 border-white/40 border-t-white" />
                ) : (
                  <ArrowUp size={16} strokeWidth={2.25} />
                )}
              </button>
            </div>
          </div>
          {preview && <ImageViewer url={preview.url} caption={describeImage(preview)} onClose={() => setPreview(null)} />}
        </div>
      </div>
    </div>
  );
}

/** 新对话页的品牌标：圆角底板 + 强调色渐变；进场描线再填色，之后浮动、呼吸，闪电描线和从左上往右下的扫光轮着来（styles.css 的 .hero-mark）。 */
function HeroMark() {
  return (
    <div className="hero-mark" aria-hidden>
      <span className="hero-mark-halo" />
      <span className="hero-mark-tile" />
      <svg className="hero-mark-svg" viewBox={MARK_VIEWBOX}>
        <defs>
          <linearGradient id="hero-mark-gradient" x1="0" y1="0" x2="1" y2="1">
            <stop offset="0" style={{ stopColor: "color-mix(in srgb, var(--color-accent) 70%, #5ac8fa)" }} />
            <stop offset="1" style={{ stopColor: "color-mix(in srgb, var(--color-accent) 75%, #5e5ce6)" }} />
          </linearGradient>
          <filter id="hero-mark-glow" x="-20%" y="-20%" width="140%" height="140%">
            <feGaussianBlur stdDeviation="18" />
          </filter>
        </defs>
        <path className="hero-mark-fill" d={MARK_PATH} fill="url(#hero-mark-gradient)" />
        <path className="hero-mark-stroke" d={MARK_PATH} pathLength={1} />
        <path className="hero-mark-bolt-glow" d={MARK_PATH} pathLength={1} filter="url(#hero-mark-glow)" />
        <path className="hero-mark-bolt" d={MARK_PATH} pathLength={1} />
      </svg>
      <span className="hero-mark-shine" />
    </div>
  );
}

/** 「选择项目」：侧栏里的项目、选文件夹、不选（日常聊天）。 */
function ProjectPicker({
  cwd,
  name,
  projects,
  canChat,
  onPick,
}: {
  cwd: string | null;
  name: string | null;
  projects: DirProject[];
  canChat: boolean;
  onPick: (cwd: string | null) => void;
}) {
  // 选文件夹框打不开（浏览器预览）就不给这一项。
  const [canBrowse, setCanBrowse] = useState(true);
  const browse = async () => {
    try {
      const dir = await pickDirectory(cwd ?? undefined);
      if (dir) onPick(dir);
    } catch {
      setCanBrowse(false);
    }
  };
  const item = (active: boolean) =>
    `motion-colors flex h-8 shrink-0 items-center gap-2.5 px-2.5 text-left text-[13px] ${
      active ? "bg-[#0a84ff14] text-ink" : "text-ink-2 hover:bg-hover"
    }`;
  return (
    <div className="flex min-w-0 items-center">
      <Popover
        title="选择项目"
        align="left"
        side="top"
        wrapperClassName="min-w-0"
        panelClassName="min-w-[260px] max-w-[340px] max-h-80"
        className={`motion-colors flex h-7 min-w-0 items-center gap-1.5 rounded-full px-2 text-[13px] font-medium ${
          cwd ? "text-ink hover:bg-[#ececf0]" : "text-ink-4 hover:bg-[#ececf0] hover:text-ink-2"
        }`}
        trigger={
          <>
            {cwd ? <FolderOpen size={14} className="shrink-0 text-accent" /> : <Folder size={14} className="shrink-0" />}
            <span key={cwd ?? ""} className="enter-fade min-w-0 truncate" title={cwd ?? undefined}>
              {name ?? "选择项目"}
            </span>
            <ChevronDown size={11} className="shrink-0 text-ink-4" />
          </>
        }
      >
        {(close) => (
          <>
            <div className="px-2.5 pb-1 pt-1.5 text-[11px] font-semibold tracking-[0.275px] text-ink-4">项目</div>
            {projects.length === 0 && <div className="px-2.5 pb-1.5 text-xs text-ink-4">还没有项目</div>}
            <div className="thin-scroll flex min-h-0 flex-col overflow-y-auto">
              {projects.map((p) => (
                <button
                  key={p.key}
                  type="button"
                  title={p.path}
                  onClick={() => {
                    close();
                    onPick(p.path);
                  }}
                  className={item(p.path === cwd)}
                >
                  <Folder size={14} className={p.path === cwd ? "text-accent" : "text-ink-3"} />
                  <span className="min-w-0 flex-1 truncate">{p.name}</span>
                  {p.path === cwd && <Check size={13} className="shrink-0 text-accent" />}
                </button>
              ))}
            </div>
            <div className="mt-1 flex flex-col border-t border-line-soft pt-1">
              {canBrowse && (
                <button
                  type="button"
                  onClick={() => {
                    close();
                    void browse();
                  }}
                  className={item(false)}
                >
                  <FolderOpen size={14} className="text-ink-3" />
                  <span className="flex-1">选择文件夹…</span>
                </button>
              )}
              {canChat && (
                <button
                  type="button"
                  onClick={() => {
                    close();
                    onPick(null);
                  }}
                  className={item(cwd === null)}
                >
                  <MessageCircle size={14} className={cwd === null ? "text-accent" : "text-ink-3"} />
                  <span className="flex-1">不选项目（{CHAT_LABEL}）</span>
                  {cwd === null && <Check size={13} className="shrink-0 text-accent" />}
                </button>
              )}
            </div>
          </>
        )}
      </Popover>
      {cwd && canChat && (
        <button
          type="button"
          title={`不选项目，改成${CHAT_LABEL}`}
          onClick={() => onPick(null)}
          className="pop-in motion-colors ml-0.5 flex size-5 shrink-0 items-center justify-center rounded-full text-ink-4 hover:bg-[#ececf0] hover:text-ink-2"
        >
          <X size={11} />
        </button>
      )}
    </div>
  );
}
