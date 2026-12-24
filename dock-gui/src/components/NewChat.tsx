// 新对话页：打开就能输入。中间一句欢迎语，底部是输入框；输入框上面一行选在哪跑
// （「此计算机」/ 远程 Dock）和项目（可选）。不选项目 = 日常聊天，目录由 Dock 建。
// 换计算机 = 主界面切到那台 Dock 的新对话页：项目、预设、模型、推理、审批都用那台的；
// 打的字和图跟过去（carryDraft），选的项目不跟（路径是另一台机器上的）。没打开的远程先连上。
// 预设在输入框上面选。发第一条之前就 `thread/start`（silent，确认 live 后再 hidePending），
// 输入框复用 Composer：模型 / 推理 / 审批走 `thread/environment/get`。草稿用 draftScope，
// 不跟会话 id，换项目 / 预设 / 切走再回来字和图都还在。发出去再进侧栏。

import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Folder, FolderOpen, Laptop, MessageCircle, Server, Settings2, X } from "lucide-react";
import { isRunning } from "dock-core";
import { MASTER_PRESET, presetsFor, type PresetOption } from "../model";
import { CHAT_LABEL, basename, useApp, useEnv, useGatewayId, useGateways, useThreadSelector, type DirProject, type GatewayAttention, useDockStore } from "../dock/store";
import { remoteList, remoteWhere, type Remote } from "../dock/remote";
import { Composer, carryDraft, forgetDraft } from "./Composer";
import { MenuButton, Popover } from "./Popover";
import { pickDirectory } from "./pickDirectory";
import { presetIcon } from "./presetIcon";
import { MARK_PATH, MARK_VIEWBOX } from "../assets/markPath";
import { COMPOSER_WIDTH } from "./Transcript";

/** 切走再回来时留着的草稿（这一页没有会话 id，只有一份）。图不带走。 */
let draft = "";

export function NewChat({
  presets,
  defaultPreset,
  chatPreset,
  projects,
  initialCwd,
  initialPreset,
  initialCommand = null,
  remoteName,
  onPickComputer,
  canChat,
  onStarted,
  onManagePresets,
  bare = false,
  draftScope = "new-chat",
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
  /** 一打开就放到输入框开头的命令（技能页的「立即试用」）；打了一半的字留在它后面。 */
  initialCommand?: string | null;
  /** 连的是远程 Dock：「此计算机」换成它的名字。 */
  remoteName: string | null;
  /** 换计算机（`"local"` 或远程连接 id）：切到那台的新对话页。 */
  onPickComputer: (id: string) => void;
  /** 网关认不认日常聊天；不认就必须选项目。 */
  canChat: boolean;
  /** 发出去之后切到这一页。 */
  onStarted: (id: string) => void;
  /** 去「Agent 预设」整页。 */
  onManagePresets: () => void;
  /** 只画输入框那一块（在哪跑 / 项目 / 预设 + 输入框），不画欢迎语和开场示例：Spatial Workspace 底部用。 */
  bare?: boolean;
  /** 草稿按什么存：经典新对话页是 `new-chat`；同时挂着的另一份（Spatial Workspace）要另起一个，免得互相盖。 */
  draftScope?: string;
}) {
  const store = useDockStore();
  const [cwd, setCwd] = useState<string | null>(initialCwd);
  const [picked, setPicked] = useState<string | null>(initialPreset);
  const [threadId, setThreadId] = useState<string | null>(null);
  const [startError, setStartError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  const keep = useRef(false);
  const seeded = useRef(false);
  const gw = useGatewayId();
  const env = useEnv(threadId);
  const running = useThreadSelector(threadId, isRunning);
  const stopping = useApp().stopping.has(threadId ?? "");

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
  // 不绑项目的只能用 Master，项目里不列 Master（Dock 侧同样绑着）。
  const shown = presetsFor(cwd && scoped?.cwd === cwd ? scoped.presets : presets, !cwd);
  const masterOnly = !cwd && shown.length === 1 && shown[0].id === MASTER_PRESET;
  const fallback = cwd ? defaultPreset : chatPreset;
  const presetId =
    [picked, fallback, defaultPreset].find((id) => id && shown.some((p) => p.id === id)) ?? shown[0]?.id ?? null;
  const preset = shown.find((p) => p.id === presetId) ?? null;
  const PresetIcon = presetIcon(presetId);
  const starters = (preset?.starters ?? []).filter((t) => t.trim());

  const project = cwd ? (projects.find((p) => p.path === cwd)?.name ?? basename(cwd)) : null;
  const needsProject = !cwd && !canChat;

  // 预设和目录定了就开会话：输入框才能走现有会话的模型 / 推理 / 审批。
  // 先 silent 开会话，确认这次 effect 还活着再 hidePending，避免被取消的那次更晚结束把当前页挤进侧栏。
  useEffect(() => {
    if (!presetId || needsProject) {
      setThreadId(null);
      return;
    }
    let live = true;
    let created: string | null = null;
    keep.current = false;
    setStartError(null);
    store.startThread(cwd, presetId, true).then((id) => {
      if (!live) {
        if (id) void store.remove(id);
        return;
      }
      if (!id) {
        setStartError("没能开出会话，点这里再试一次。");
        return;
      }
      created = id;
      store.hidePending(id);
      setThreadId(id);
    });
    return () => {
      live = false;
      setThreadId(null);
      if (created && !keep.current) void store.remove(created);
    };
  }, [cwd, presetId, needsProject, retry]);
  // 开会话之前点的开场示例：Composer 挂上再填。之后换项目不重填，免得盖掉正在打的字。
  useEffect(() => {
    if (!threadId) return;
    if (!seeded.current) {
      if (draft) store.fillComposer(threadId, draft, "replace");
      else if (initialCommand) store.fillComposer(threadId, initialCommand, "command");
      draft = "";
    }
    seeded.current = true;
  }, [threadId]);

  /** 会话里有东西了：忘掉草稿，露到侧栏，进去。 */
  const started = async (id: string) => {
    draft = "";
    forgetDraft(gw, draftScope);
    await store.revealPending(id);
    onStarted(id);
  };

  return (
    <div className={bare ? "flex flex-col" : "flex min-h-0 flex-1 flex-col"}>
      {!bare && (
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-4 px-6">
          <HeroMark />
          <h1 key={project ?? "chat"} className="enter-up text-center text-[26px] font-semibold tracking-[-0.4px] text-ink">
            {project ? `在 ${project} 里做点什么？` : "想聊点什么？"}
          </h1>
          <p className="enter-fade max-w-[420px] text-center text-xs leading-[1.6] text-ink-4">
            {project
              ? "会话归到这个项目，在它的目录里读写、跑命令。"
              : canChat
                ? masterOnly
                  ? "不选项目就是 Master：先在这里聊、想清楚，再派到各个项目的会话里做，结果会送回这里。"
                  : "不选项目就是日常聊天：适合先头脑风暴、理清需求，Dock 给它单独建一个目录。"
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
                    if (threadId) store.fillComposer(threadId, t.trim(), "replace");
                    else draft = t.trim();
                  }}
                  className="motion-colors max-w-[360px] truncate rounded-full border border-line-strong bg-white px-3 py-1.5 text-xs text-ink-2 shadow-sm hover:border-accent hover:text-accent"
                >
                  {t.trim()}
                </button>
              ))}
            </div>
          )}
        </div>
      )}

      <div className={bare ? "flex w-full shrink-0 flex-col" : `mx-auto flex w-full shrink-0 flex-col ${COMPOSER_WIDTH}`}>
        {/* 输入框上面那一行：在哪跑 + 项目 + 预设。底下垫一块灰，输入框压在它下沿上。 */}
        <div data-composer-strip className="glass-tile mx-7 -mb-4 flex items-center gap-1 rounded-t-[18px] bg-[#f5f5f7] px-2.5 pb-5 pt-1.5">
          <ComputerPicker
            current={gw}
            name={remoteName ?? "此计算机"}
            onPick={(id) => {
              carryDraft(gw, id, draftScope);
              onPickComputer(id);
            }}
          />
          <ProjectPicker
            cwd={cwd}
            name={project}
            projects={projects}
            canChat={canChat}
            onPick={(dir) => setCwd(dir)}
          />
          {masterOnly ? (
            <span
              title="不绑项目的会话用 Master：在这里聊、想清楚，再派到各个项目里做"
              className="ml-0.5 flex h-7 min-w-0 items-center gap-1.5 rounded-full px-2 text-[13px] font-medium text-ink-3"
            >
              <PresetIcon size={13} strokeWidth={1.75} />
              <span className="max-w-[140px] truncate">{preset?.label ?? "Master"}</span>
            </span>
          ) : (
          <MenuButton
            title="Agent 预设（创建时定下，之后不换）"
            align="left"
            header="Agent 预设"
            options={shown.map((p) => ({ id: p.id, label: p.label, icon: presetIcon(p.id) }))}
            value={presetId ?? ""}
            onPick={setPicked}
            className="motion-colors ml-0.5 flex h-7 min-w-0 items-center gap-1.5 rounded-full px-2 text-[13px] font-medium text-ink-3 hover:bg-[#ececf0]"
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
          )}
        </div>

        {threadId ? (
          <Composer
            threadId={threadId}
            draftScope={draftScope}
            settings={env}
            running={running}
            stopping={stopping}
            onSend={async (text, images, mode) => {
              keep.current = true;
              const ok = await store.send(threadId, text, images, mode);
              if (ok) await started(threadId);
              else keep.current = false;
              return ok;
            }}
            onStop={() => store.cancel(threadId)}
            onSetModel={(m) => store.setModel(threadId, m)}
            onSetApproval={(mode) => store.setApproval(threadId, mode)}
            onSetReasoning={(effort) => store.setReasoning(threadId, effort)}
            loadCommands={store.commandTable}
            onExtension={async (text) => {
              keep.current = true;
              const r = await store.runExtension(threadId, text);
              // 开了一轮（技能、工作流）：这就是一个会话了，进去看。
              if (r?.kind === "submitted") await started(threadId);
              else keep.current = false;
              return r;
            }}
            onStartGoal={async (text, images) => {
              keep.current = true;
              const ok = await store.startGoal(threadId, text, images);
              if (ok) await started(threadId);
              else keep.current = false;
              return ok;
            }}
            loadContext={() => store.contextBreakdown(threadId)}
            onCompact={() => void store.compact(threadId)}
          />
        ) : (
          <div className="glass-card relative mx-4 mb-3 flex h-[108px] items-center justify-center rounded-[22px] border border-line-strong bg-white px-4 text-xs text-ink-4 shadow-[0px_8px_28px_rgba(0,0,0,0.1)]">
            {needsProject ? (
              "先在上面选一个项目"
            ) : startError ? (
              <button type="button" onClick={() => setRetry((n) => n + 1)} className="text-accent hover:underline">
                {startError}
              </button>
            ) : (
              "正在开会话…"
            )}
          </div>
        )}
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

/** 在哪跑：此计算机 + 打开着的远程 + 存着但没打开的远程（选了就连上）。 */
function ComputerPicker({ current, name, onPick }: { current: string; name: string; onPick: (id: string) => void }) {
  const { entries } = useGateways();
  const [saved, setSaved] = useState<Remote[]>([]);
  const load = () =>
    remoteList()
      .then((r) => setSaved(r.remotes))
      .catch(() => {});
  // 名单在设置里增删：打开过的连接变了也重读一次。
  useEffect(() => {
    void load();
  }, [entries.length]);
  const opened = new Set(entries.map((e) => e.id));
  const rows: { id: string; label: string; where: string; attention: GatewayAttention; connected: boolean }[] = [
    { id: "local", label: "此计算机", where: "本机 Dock", attention: entries.find((e) => e.id === "local")?.attention ?? null, connected: true },
    ...saved.map((r) => ({
      id: r.id,
      label: r.name,
      where: remoteWhere(r),
      attention: entries.find((e) => e.id === r.id)?.attention ?? null,
      connected: opened.has(r.id),
    })),
  ];
  const remote = current !== "local";
  return (
    <Popover
      title="在哪台计算机上跑"
      align="left"
      side="top"
      wrapperClassName="min-w-0 shrink-0"
      panelClassName="min-w-[260px] max-w-[340px] max-h-80"
      className="motion-colors flex h-7 min-w-0 items-center gap-1.5 rounded-full px-2 text-[13px] font-medium text-ink-2 hover:bg-[#ececf0]"
      trigger={
        <>
          {remote ? <Server size={14} className="shrink-0 text-ink-3" /> : <Laptop size={14} className="shrink-0 text-ink-3" />}
          <span key={current} className="enter-fade max-w-[160px] truncate">
            {name}
          </span>
          <ChevronDown size={11} className="shrink-0 text-ink-4" />
        </>
      }
    >
      {(close) => (
        <>
          <div className="px-2.5 pb-1 pt-1.5 text-[11px] font-semibold tracking-[0.275px] text-ink-4">计算机</div>
          <div className="thin-scroll flex min-h-0 flex-col overflow-y-auto">
            {rows.map((r) => {
              const active = r.id === current;
              const Icon = r.id === "local" ? Laptop : Server;
              return (
                <button
                  key={r.id}
                  type="button"
                  title={r.where}
                  onClick={() => {
                    close();
                    if (!active) onPick(r.id);
                  }}
                  className={`motion-colors flex shrink-0 items-center gap-2.5 px-2.5 py-1.5 text-left ${
                    active ? "bg-[#0a84ff14]" : "hover:bg-hover"
                  }`}
                >
                  <Icon size={14} className={active ? "shrink-0 text-accent" : "shrink-0 text-ink-3"} />
                  <span className="flex min-w-0 flex-1 flex-col">
                    <span className="truncate text-[13px] text-ink">{r.label}</span>
                    <span className="truncate font-mono text-[11px] text-ink-4">
                      {r.connected ? r.where : `${r.where} · 未连接`}
                    </span>
                  </span>
                  {r.attention === "error" && <span className="size-1.5 shrink-0 rounded-full bg-[#ff3b30]" />}
                  {active && <Check size={13} className="shrink-0 text-accent" />}
                </button>
              );
            })}
          </div>
          <div className="mt-1 flex flex-col border-t border-line-soft pt-1">
            <button
              type="button"
              onClick={() => {
                close();
                window.dispatchEvent(new CustomEvent("dock:open-settings", { detail: "gateway" }));
              }}
              className="motion-colors flex h-8 shrink-0 items-center gap-2.5 px-2.5 text-left text-[13px] text-ink-2 hover:bg-hover"
            >
              <Settings2 size={14} className="text-ink-3" />
              <span className="flex-1">添加 / 管理远程 Dock…</span>
            </button>
          </div>
        </>
      )}
    </Popover>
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
