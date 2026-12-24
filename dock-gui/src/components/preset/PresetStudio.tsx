// 预设编辑器：嵌在侧栏「Agent 预设」整页的右边，改一个预设，或新建一个。
// 设计：wonder-ui/preset/PresetEditor*（emil 基本信息 / moyo 提示词 / tway 工具 / monk 名册 /
// oban 子代理 / paty 内置 / slur 未保存 / rone 校验 / sero 损坏 / tamp 搜索无结果）。
//
// 新建：草稿只在内存里，按「基本信息 → 提示词 → 工具 → 技能 → MCP → 插件 → 子代理 → 开场示例 →
// 检查并创建」一步步配（也能随便跳）；点「创建预设」才 `preset/create { preset }` 一次写下整份，
// 校验不过 Dock 什么都不留。改：`preset/get` 读、`preset/update` 整份写回。
// 没保存就离开整页：草稿留在内存（stash），回来接着改。

import { useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState, type ReactNode, type Ref } from "react";
import { openPath } from "@tauri-apps/plugin-opener";
import {
  ArrowLeft,
  ArrowRight,
  Check,
  CircleAlert,
  ExternalLink,
  FileText,
  FileWarning,
  Folder,
  GitFork,
  Info,
  ListChecks,
  LoaderCircle,
  MessageSquareText,
  MessageSquarePlus,
    RotateCcw,
  Server,
  Sparkles,
  Trash2,
  TriangleAlert,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import { PluginIcon } from "../icons";
import type { CatalogTool, PresetDetail, PresetDraft, PresetOption, SubagentDraft } from "../../model";
import { store } from "../../dock/store";
import { AgentEditor, AgentsSection, BasicSection, PromptSection, ToolsSection, type Errors } from "./sections";
import { MAX_STARTER_CHARS, MAX_STARTERS, McpSection, PluginsSection, ReviewSection, SkillsSection, StartersSection, type ReviewTarget } from "./scopes";
import { ToolModeSwitch, ToolPicker } from "./ToolPicker";
import { charDelta, collabProblems, copyId, dropRole, renameRole, toolCountLabel } from "./util";
import { CollabDiagram, CollabEditor, FirstSamplePreview } from "./collab";
import { SectionHeader } from "./ui";
import { ICON_LIBRARY, presetIcon } from "../presetIcon";

type Section = ReviewTarget | "review";

const SECTIONS: { id: Section; label: string; icon: LucideIcon; scoped?: boolean }[] = [
  { id: "basic", label: "基本信息", icon: Info },
  { id: "prompt", label: "角色提示词", icon: FileText },
  { id: "tools", label: "工具", icon: Wrench },
  { id: "skills", label: "技能", icon: Sparkles, scoped: true },
  { id: "mcp", label: "MCP 服务", icon: Server, scoped: true },
  { id: "plugins", label: "行为插件", icon: PluginIcon, scoped: true },
  { id: "agents", label: "子代理", icon: GitFork },
  { id: "starters", label: "开场示例", icon: MessageSquareText, scoped: true },
  { id: "review", label: "概览", icon: ListChecks },
];

/** 从零新建时 Dock 自己补进按需名单的（同 presets.rs 的 SEED_EXTRA_ON_DEMAND）。 */
const SEED_EXTRA_ON_DEMAND = ["scheduler_*", "cordis_*"];

const ROLE_ID = /^[a-z0-9][a-z0-9-]{0,31}$|^[㐀-鿿]{1,16}$/;

/** 编辑器在改什么：一个已有的预设，或一份还没落盘的新预设。 */
export type EditorTarget = { kind: "edit"; id: string } | { kind: "create" };

export const targetKey = (t: EditorTarget) => (t.kind === "edit" ? `edit:${t.id}` : "create");

/** 整页切预设 / 关编辑器前问一句（有没保存的改动就弹确认）。 */
export interface EditorHandle {
  guard: (then: () => void) => void;
}

/** 没保存就离开整页时留下的草稿，按编辑对象记。 */
interface Stash {
  detail: PresetDetail;
  original: PresetDraft;
  draft: PresetDraft;
  section: Section;
  base: string | null;
}
const stashes = new Map<string, Stash>();

/** 有没保存的新预设草稿吗（整页据此在列表顶上画一行「新预设（未创建）」）。 */
export const hasCreateStash = () => stashes.has("create");

/** 这个预设有没保存的改动留着吗（整页列表上画个点）。 */
export const hasEditStash = (id: string) => stashes.has(`edit:${id}`);

/** 协作图上主代理用的图标：草稿选的，没选按 id 猜。 */
const presetIconOf = (d: PresetDraft, id: string) => (d.icon && ICON_LIBRARY.find((i) => i.name === d.icon)?.icon) || presetIcon(id || null);

function toDraft(d: PresetDetail): PresetDraft {
  return {
    name: d.name,
    description: d.description,
    icon: d.icon,
    order: d.order,
    persona: d.persona,
    replacePrompt: d.replacePrompt,
    tools: d.tools,
    residentTools: d.residentTools,
    onDemandTools: d.onDemandTools,
    skills: d.skills,
    mcpServers: d.mcpServers,
    plugins: d.plugins,
    hooks: d.hooks,
    starters: d.starters,
    // 老 Dock 不带这两项：不传，保存时就保持盘上原样。
    ...(d.teams ? { teams: d.teams.map((t) => ({ ...t, members: [...t.members] })) } : {}),
    ...(d.sharedState ? { sharedState: d.sharedState.map((x) => ({ ...x })) } : {}),
    agents: d.agents.map((a) => ({ ...a })),
  };
}

const BLANK: PresetDraft = {
  name: "",
  description: "",
  icon: "rocket",
  order: null,
  persona: "",
  replacePrompt: false,
  tools: null,
  residentTools: [],
  onDemandTools: null,
  skills: null,
  mcpServers: null,
  plugins: null,
  hooks: null,
  starters: [],
  teams: [],
  sharedState: [],
  agents: [],
};

/** 从零新建：照 Dock 的规矩抄一份默认预设的按需名单，界面上的「常驻 / 按需」才是真的。读不到就交给 Dock 补。 */
async function blankDraft(): Promise<PresetDraft> {
  const seed = await store
    .getPreset("code")
    .then((code) => [...new Set([...(code.onDemandTools ?? []), ...SEED_EXTRA_ON_DEMAND])])
    .catch(() => null);
  return { ...BLANK, onDemandTools: seed };
}

/** 新预设在编辑器里的「详情」：还没有 id、没有文件。 */
function freshDetail(draft: PresetDraft): PresetDetail {
  return { ...draft, id: "", origin: "user", builtin: false, available: true, error: null, path: null };
}

function validate(d: PresetDraft): Errors {
  const e: Errors = { agents: {} };
  if (!d.name.trim()) e.name = "预设名称不能为空";
  if (d.replacePrompt && !d.persona.trim()) e.persona = "整份替换系统提示时，角色提示词不能为空";
  const starters = (d.starters ?? []).filter((t) => t.trim());
  if (starters.length > MAX_STARTERS) e.starters = `开场示例最多 ${MAX_STARTERS} 条`;
  else if (starters.some((t) => [...t.trim()].length > MAX_STARTER_CHARS)) e.starters = `开场示例每条最多 ${MAX_STARTER_CHARS} 字`;
  d.agents.forEach((a, i) => {
    const bad: { id?: string; persona?: string } = {};
    if (!a.id) bad.id = "子代理 id 不能为空";
    else if (!ROLE_ID.test(a.id)) bad.id = "id 只能是小写字母、数字、-（字母或数字开头），或 1–16 个汉字";
    else if (d.agents.some((b, j) => j !== i && b.id === a.id)) bad.id = `id 重复：${a.id}`;
    if (a.replacePrompt && !a.persona.trim()) bad.persona = "整份替换系统提示时，提示词不能为空";
    if (bad.id || bad.persona) e.agents[i] = bad;
  });
  const collab = collabProblems(d);
  if (collab.length) e.collab = collab;
  return e;
}

/** 校验结果摊平成「哪一步、什么问题」（概览 / 检查页列出来，点了跳过去）。 */
function problemsOf(e: Errors): { section: ReviewTarget; text: string }[] {
  const out: { section: ReviewTarget; text: string }[] = [];
  if (e.name) out.push({ section: "basic", text: e.name });
  if (e.persona) out.push({ section: "prompt", text: e.persona });
  if (e.starters) out.push({ section: "starters", text: e.starters });
  for (const [i, a] of Object.entries(e.agents)) {
    for (const text of [a.id, a.persona]) if (text) out.push({ section: "agents", text: `第 ${Number(i) + 1} 个子代理：${text}` });
  }
  for (const text of e.collab ?? []) out.push({ section: "agents", text: `协作方式：${text}` });
  return out;
}

/** 未保存确认里的「改了什么」。 */
function changes(a: PresetDraft, b: PresetDraft): string[] {
  const same = (x: unknown, y: unknown) => JSON.stringify(x ?? null) === JSON.stringify(y ?? null);
  const out: string[] = [];
  if (a.name !== b.name || a.description !== b.description || a.icon !== b.icon || a.order !== b.order) out.push("基本信息");
  if (a.persona !== b.persona) out.push(`角色提示词 (${charDelta(a.persona, b.persona)})`);
  else if (a.replacePrompt !== b.replacePrompt) out.push("替换模式");
  if (!same(a.tools, b.tools) || !same(a.residentTools, b.residentTools) || !same(a.onDemandTools, b.onDemandTools)) out.push("工具");
  if (!same(a.skills, b.skills)) out.push("技能");
  if (!same(a.mcpServers, b.mcpServers)) out.push("MCP 服务");
  if (!same(a.plugins, b.plugins) || !same(a.hooks, b.hooks)) out.push("行为插件");
  if (!same(a.agents, b.agents)) out.push("子代理");
  if (!same(a.teams, b.teams) || !same(a.sharedState, b.sharedState)) out.push("协作方式");
  if (!same(a.starters, b.starters)) out.push("开场示例");
  return out;
}

export function PresetStudio({
  target,
  presets,
  ref,
  onSaved,
  onCancelCreate,
  onDeleted,
  onOpenMcp,
  onStartChat,
  sidebarTop,
}: {
  target: EditorTarget;
  /** 新建时「以哪个预设为起点」的候选。 */
  presets: PresetOption[];
  ref?: Ref<EditorHandle>;
  /** 新预设创建成功，回它的 id（整页切过去改它）。 */
  onSaved: (id: string) => void;
  /** 新建时点了「取消」。 */
  onCancelCreate: () => void;
  /** 删掉了这个预设（或恢复了内置）。 */
  onDeleted: (id: string) => void;
  onOpenMcp: () => void;
  /** 用这个预设开新对话。 */
  onStartChat: (presetId: string) => void;
  /** 左栏顶上（整页的预设切换器 + 新建），分区导航接在它下面。 */
  sidebarTop: ReactNode;
}) {
  const creating = target.kind === "create";
  const key = targetKey(target);
  const scopes = store.canPresetScopes();
  const shownSections = SECTIONS.filter((s) => scopes || !s.scoped);
  const [detail, setDetail] = useState<PresetDetail | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<CatalogTool[] | null>(null);
  const [original, setOriginal] = useState<PresetDraft | null>(null);
  const [draft, setDraft] = useState<PresetDraft | null>(null);
  const [section, setSection] = useState<Section>("basic");
  const [visited, setVisited] = useState<Set<Section>>(() => new Set(["basic"]));
  const [restored, setRestored] = useState(false);
  const [base, setBase] = useState<string | null>(null);
  const [baseLoading, setBaseLoading] = useState(false);
  const [editing, setEditing] = useState<number | null>(null);
  const [picking, setPicking] = useState(false);
  // 子代理工具弹窗：名单空着时停在「自选」而不是「不用工具」（见 modeOf）。
  const [pickingEmpty, setPickingEmpty] = useState(false);
  const [attempted, setAttempted] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [leaving, setLeaving] = useState<null | (() => void)>(null);
  const [deleting, setDeleting] = useState(false);
  const preview = store.canPresetPreview();
  // 概览里看谁的第一次采样（`null` = 主代理）；协作图上点代理也改它。
  const [previewRole, setPreviewRole] = useState<string | null>(null);

  const go = (s: Section) => {
    setSection(s);
    setEditing(null);
    setVisited((v) => (v.has(s) ? v : new Set(v).add(s)));
  };

  const load = useCallback(async () => {
    if (target.kind === "edit") {
      const d = await store.getPreset(target.id);
      setDetail(d);
      setOriginal(toDraft(d));
      setDraft(toDraft(d));
      return;
    }
    const blank = await blankDraft();
    setDetail(freshDetail(blank));
    setOriginal(blank);
    setDraft(blank);
  }, [target]);

  useEffect(() => {
    const stash = stashes.get(key);
    if (stash) {
      setDetail(stash.detail);
      setOriginal(stash.original);
      setDraft(stash.draft);
      setSection(stash.section);
      setBase(stash.base);
      setVisited(new Set(SECTIONS.map((s) => s.id)));
      setRestored(true);
    } else {
      load().catch((e) => setLoadError(e instanceof Error ? e.message : String(e)));
    }
    store
      .toolCatalog()
      .then(setCatalog)
      .catch(() => setCatalog([]));
    // 编辑对象换了整个组件会重挂（key），这里只在挂上时跑。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const dirty = !!draft && !!original && JSON.stringify(draft) !== JSON.stringify(original);
  const errors = useMemo(() => (draft ? validate(draft) : null), [draft]);
  const problems = errors ? problemsOf(errors) : [];
  const shown = attempted ? errors : null;
  const bad = problems.length;

  // 没保存就被卸下（离开整页、切到别的会话）：草稿留着，回来接着改。只在卸下时看最后一次画出来的
  // 状态；存成功 / 放弃 / 删除之后离开的不留（`settled`）。
  const latest = useRef<{ dirty: boolean; stash: Stash | null }>({ dirty: false, stash: null });
  latest.current = {
    dirty,
    stash: detail && original && draft ? { detail, original, draft, section, base } : null,
  };
  const settled = useRef(false);
  useEffect(
    () => () => {
      const { dirty, stash } = latest.current;
      if (!settled.current && dirty && stash) stashes.set(key, stash);
    },
    [key],
  );
  /** 不留草稿地离开（存好了、放弃了、删掉了）。 */
  const leave = (then: () => void) => {
    settled.current = true;
    stashes.delete(key);
    then();
  };

  const patch = (p: Partial<PresetDraft>) => {
    setSaved(false);
    setDraft((d) => (d ? { ...d, ...p } : d));
  };
  // 改 id / 删角色时，分组和共享状态里提到它的地方跟着改，不留悬空的成员。
  const patchAgent = (i: number, p: Partial<SubagentDraft>) =>
    patch({
      ...(p.id !== undefined ? renameRole(draft!, draft!.agents[i].id, p.id) : {}),
      agents: draft!.agents.map((a, j) => (j === i ? { ...a, ...p } : a)),
    });

  /** 新建时换起点：照那个预设复制一份，名字 / 图标 / 一句话描述用户填过的留着。 */
  const pickBase = async (id: string | null) => {
    if (!draft) return;
    setBase(id);
    setBaseLoading(true);
    try {
      const from = id ? toDraft(await store.getPreset(id)) : await blankDraft();
      setDraft((d) =>
        d
          ? {
              ...from,
              name: d.name,
              icon: d.icon !== BLANK.icon ? d.icon : (from.icon ?? d.icon),
              description: d.description.trim() ? d.description : from.description,
              order: null,
              agents: from.agents.map((a) => ({ ...a, builtin: false, fresh: true })),
            }
          : d,
      );
      setSaved(false);
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
    } finally {
      setBaseLoading(false);
    }
  };

  const save = async (): Promise<boolean> => {
    if (!draft || !detail) return false;
    setAttempted(true);
    setSaveError(null);
    const first = problemsOf(validate(draft))[0];
    if (first) {
      go(first.section);
      return false;
    }
    setSaving(true);
    try {
      if (creating) {
        const id = await store.createPresetFrom(draft);
        leave(() => onSaved(id));
        return true;
      }
      await store.updatePreset(detail.id, draft);
      stashes.delete(key);
      await load();
      setAttempted(false);
      setSaved(true);
      setRestored(false);
      return true;
    } catch (err) {
      setSaveError(err instanceof Error ? err.message.replace(/^preset\/(update|create): /, "") : String(err));
      return false;
    } finally {
      setSaving(false);
    }
  };

  const discard = () => {
    stashes.delete(key);
    if (original) setDraft(original);
    setRestored(false);
    setAttempted(false);
    setSaveError(null);
  };

  // 离开前有改动就先问（设计 slur）。
  const guard = useCallback(
    (then: () => void) => {
      if (dirty) setLeaving(() => then);
      else then();
    },
    [dirty],
  );
  useImperativeHandle(ref, () => ({ guard }), [guard]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (leaving) setLeaving(null);
      else if (picking) setPicking(false);
      else if (editing !== null) setEditing(null);
      else return;
      e.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [leaving, picking, editing]);

  const addAgent = () => {
    const agents = [
      ...draft!.agents,
      { id: "", name: "", description: "", persona: "", tools: null, replacePrompt: false, listings: false, readOnly: false, keepAlive: false, builtin: false, fresh: true },
    ];
    patch({ agents });
    setEditing(agents.length - 1);
  };
  const copyAgent = (i: number) => {
    const a = draft!.agents[i];
    const id = copyId(a.id, draft!.agents.map((x) => x.id));
    patch({ agents: [...draft!.agents, { ...a, id, name: a.name ? `${a.name} 副本` : "", builtin: false, fresh: true }] });
  };
  const removeAgent = (i: number) =>
    patch({ ...dropRole(draft!, draft!.agents[i].id), agents: draft!.agents.filter((_, j) => j !== i) });

  const remove = async () => {
    if (!detail) return;
    setSaving(true);
    try {
      await store.deletePreset(detail.id);
      leave(() => onDeleted(detail.id));
    } catch (e) {
      setSaveError(e instanceof Error ? e.message : String(e));
      setSaving(false);
      setDeleting(false);
    }
  };

  const originTag = !detail
    ? null
    : creating
      ? "未创建"
      : detail.builtin
        ? detail.origin === "shipped"
          ? "系统内置"
          : "内置 · 已修改"
        : detail.origin === "project"
          ? "项目"
          : "用户全局";

  // ---- 损坏的预设（设计 sero） ----
  if (detail && !detail.available) {
    return (
      <Frame side={sidebarTop}>
        <Header crumbs={[detail.id]} tag={<Tag tone="red">文件损坏</Tag>} actions={null} />
        <Broken detail={detail} onRebuilt={load} />
      </Frame>
    );
  }

  const agent = editing !== null ? draft?.agents[editing] : undefined;
  const name = draft?.name.trim() || detail?.name || (creating ? "新预设" : "");
  const step = shownSections.findIndex((s) => s.id === section);
  const last = step === shownSections.length - 1;
  const reviewLabel = creating ? "检查并创建" : "概览";
  const sectionLabel = section === "review" ? reviewLabel : (SECTIONS.find((s) => s.id === section)?.label ?? "");
  const nav = (
    <Nav
      sections={shownSections}
      section={agent ? "agents" : section}
      onSection={go}
      creating={creating}
      visited={visited}
      reviewLabel={reviewLabel}
      counts={
        draft
          ? {
              tools: draft.tools === null ? "全部" : String(draft.tools.length),
              agents: String(draft.agents.length),
              ...(draft.skills != null ? { skills: String(draft.skills.length) } : {}),
              ...(draft.mcpServers != null ? { mcp: String(draft.mcpServers.length) } : {}),
              ...(draft.plugins != null ? { plugins: String(draft.plugins.length) } : {}),
              ...((draft.starters ?? []).length ? { starters: String((draft.starters ?? []).length) } : {}),
            }
          : {}
      }
      errors={
        shown
          ? {
              basic: shown.name ? 1 : 0,
              prompt: shown.persona ? 1 : 0,
              starters: shown.starters ? 1 : 0,
              agents: Object.keys(shown.agents).length,
            }
          : undefined
      }
    />
  );

  return (
    <Frame
      side={
        <>
          {sidebarTop}
          {nav}
        </>
      }
    >
      <Header
        crumbs={agent ? [name, "子代理", agent.id || "新子代理"] : [name, sectionLabel]}
        tag={originTag && <Tag tone={creating ? "violet" : detail?.builtin ? "blue" : "gray"}>{originTag}</Tag>}
        actions={
          agent ? (
            <>
              <button type="button" onClick={() => setEditing(null)} className={lightButton}>
                <ArrowLeft size={13} /> 返回名册
              </button>
              {!creating && (
                <button type="button" disabled={saving} onClick={async () => (await save()) && setEditing(null)} className={primaryButton}>
                  {saving && <LoaderCircle size={13} className="animate-spin" />}
                  完成并保存
                </button>
              )}
            </>
          ) : creating ? (
            <>
              <button type="button" onClick={() => guard(() => leave(onCancelCreate))} className={lightButton}>
                取消
              </button>
              <button
                type="button"
                disabled={!draft || saving}
                onClick={() => (section === "review" ? save() : go("review"))}
                className={primaryButton}
                title={section === "review" ? "写进 ~/.dock/presets" : "先看一遍整份配置"}
              >
                {saving ? <LoaderCircle size={13} className="animate-spin" /> : <Check size={13} />}
                {section === "review" ? "创建预设" : "检查并创建"}
              </button>
            </>
          ) : (
            <>
              {dirty ? (
                <span className="enter-fade mr-1 flex items-center gap-1.5 text-xs font-medium text-[#ff9500]">
                  <span className="size-2 rounded-full bg-[#ff9500]" />
                  有未保存改动
                </span>
              ) : (
                saved && <span className="enter-fade mr-1 text-xs font-medium text-[#34c759]">已保存</span>
              )}
              {!dirty && detail && (
                <button type="button" onClick={() => onStartChat(detail.id)} className={lightButton} title="用这个预设开一个新对话">
                  <MessageSquarePlus size={13} /> 开新对话
                </button>
              )}
              {detail && detail.origin !== "shipped" && !detail.builtin && (
                <button
                  type="button"
                  onClick={() => setDeleting(true)}
                  title="删除这个预设（已经用它开过的会话不受影响）"
                  className="motion-colors flex h-[30px] items-center rounded-lg px-2 text-[#ff3b30] hover:bg-[#ff3b3014]"
                >
                  <Trash2 size={14} />
                </button>
              )}
              {dirty && (
                <button type="button" onClick={discard} className={lightButton}>
                  放弃修改
                </button>
              )}
              <button type="button" disabled={!draft || saving || !dirty} onClick={save} className={primaryButton}>
                {saving && <LoaderCircle size={13} className="animate-spin" />}
                {detail?.builtin ? "保存全局覆盖" : "保存"}
              </button>
            </>
          )
        }
      />

      {detail?.builtin && !agent && (
        <div className="enter-fade flex h-10 shrink-0 items-center justify-between gap-4 border-b border-[#fef3c7] bg-[#fffbeb] px-5 text-[#92400e]">
          <span className="flex min-w-0 items-center gap-2 text-[12px] font-medium">
            <TriangleAlert size={14} className="shrink-0 text-[#d97706]" />
            <span className="truncate">内置预设：保存后在 ~/.dock/presets/{detail.id}/ 写一份覆盖，不影响安装包，可随时恢复内置。</span>
          </span>
          {detail.origin !== "shipped" && <RestoreBuiltin id={detail.id} onDone={() => leave(() => onDeleted(detail.id))} />}
        </div>
      )}
      {restored && dirty && !agent && (
        <div className="enter-fade flex h-10 shrink-0 items-center justify-between gap-4 border-b border-[#d0e4ff] bg-[#f5f9ff] px-5 text-[12px] text-ink-2">
          <span className="flex items-center gap-2">
            <Info size={14} className="text-accent" />
            {creating ? "接着上次没创建完的新预设。" : "接着上次没保存的改动。"}
          </span>
          <button type="button" onClick={discard} className="text-xs font-medium text-accent hover:underline">
            {creating ? "从头来" : "丢掉这些改动"}
          </button>
        </div>
      )}

          <main
            className={`thin-scroll flex min-h-0 min-w-0 flex-1 flex-col gap-6 overflow-y-auto bg-white ${
              section === "tools" && !agent ? "px-7 py-6" : "px-10 py-7"
            }`}
          >
            {(loadError || saveError || (shown && bad > 0)) && (
              <div className="enter-fade flex shrink-0 items-center justify-between gap-3 rounded-xl border border-[#ffd0cc] bg-[#fff5f5] px-4 py-3">
                <span className="flex items-center gap-2.5 text-[13px] font-semibold text-[#d70015]">
                  <CircleAlert size={18} className="shrink-0 text-[#ff3b30]" />
                  {loadError
                    ? `读不到这个预设：${loadError}`
                    : saveError
                      ? `${creating ? "创建" : "保存"}失败：${saveError}`
                      : `还有 ${bad} 处要改，改好才能${creating ? "创建" : "保存"}`}
                </span>
                {!loadError && !saveError && <span className="shrink-0 text-xs text-ink-4">标红的地方改好就行</span>}
              </div>
            )}
            {!draft || !detail ? (
              !loadError && (
                <span className="flex items-center gap-2 text-[12.5px] text-ink-4">
                  <LoaderCircle size={14} className="animate-spin" /> 正在读取预设…
                </span>
              )
            ) : agent && editing !== null ? (
              <AgentEditor
                key={editing}
                agent={agent}
                onChange={(p) => patchAgent(editing, p)}
                errors={shown?.agents[editing]}
                onPickTools={() => setPicking(true)}
              />
            ) : section === "basic" ? (
              <BasicSection
                detail={detail}
                draft={draft}
                patch={patch}
                errors={shown}
                start={creating ? { base, presets, onPick: pickBase, loading: baseLoading } : undefined}
              />
            ) : section === "prompt" ? (
              <PromptSection draft={draft} patch={patch} errors={shown} />
            ) : section === "tools" ? (
              <ToolsSection draft={draft} patch={patch} catalog={catalog} onOpenMcp={() => guard(onOpenMcp)} />
            ) : section === "skills" ? (
              <SkillsSection draft={draft} patch={patch} />
            ) : section === "mcp" ? (
              <McpSection draft={draft} patch={patch} />
            ) : section === "plugins" ? (
              <PluginsSection draft={draft} patch={patch} />
            ) : section === "agents" ? (
              <>
                <AgentsSection draft={draft} errors={shown} onAdd={addAgent} onEdit={setEditing} onCopy={copyAgent} onRemove={removeAgent} />
                {preview && <CollabEditor draft={draft} patch={patch} />}
              </>
            ) : section === "starters" ? (
              <StartersSection draft={draft} patch={patch} />
            ) : (
              <>
                <ReviewSection draft={draft} creating={creating} scopes={scopes} problems={problems} onSection={go} />
                {preview && (
                  <>
                    <SectionHeader
                      title="协作方式"
                      subtitle="按当前配置画：谁派活、谁回报、组里交给谁、共享状态归谁写。点一个代理，下面换成它的第一次采样"
                    />
                    <CollabDiagram draft={draft} icon={presetIconOf(draft, detail.id)} selected={previewRole} onSelect={setPreviewRole} />
                    <SectionHeader
                      title={previewRole ? `子代理 ${previewRole} 的第一次采样` : "第一次采样的完整上下文"}
                      subtitle="照真实的一轮拼出模型第一次采样收到的请求（不发）：系统提示、工具表、提醒和第一句话。预览的是当前草稿，含没保存的改动"
                    />
                    <FirstSamplePreview presetId={creating ? null : detail.id} draft={draft} role={previewRole} onRole={setPreviewRole} />
                  </>
                )}
              </>
            )}
          </main>
          {creating && !agent && draft && (
            <div className="flex h-14 shrink-0 items-center justify-between border-t border-line bg-[#fbfbfb] px-6">
              <button type="button" disabled={step <= 0} onClick={() => go(shownSections[step - 1].id)} className={`${lightButton} disabled:opacity-40`}>
                <ArrowLeft size={13} /> 上一步
              </button>
              <span className="text-xs text-ink-4">
                第 {step + 1} / {shownSections.length} 步 · 点「创建预设」之前不会写盘
              </span>
              {last ? (
                <button type="button" disabled={saving} onClick={save} className={primaryButton}>
                  {saving ? <LoaderCircle size={13} className="animate-spin" /> : <Check size={13} />}
                  创建预设
                </button>
              ) : (
                <button type="button" onClick={() => go(shownSections[step + 1].id)} className={primaryButton}>
                  下一步：{shownSections[step + 1].id === "review" ? reviewLabel : shownSections[step + 1].label} <ArrowRight size={13} />
                </button>
              )}
            </div>
          )}

      {picking && agent && editing !== null && (
        <Dialog>
          <div className="glass-dialog pop-in flex h-[640px] max-h-[88%] w-[960px] max-w-[92%] flex-col gap-4 rounded-2xl border border-[#00000015] bg-white p-5 shadow-[0px_24px_64px_rgba(0,0,0,0.24)]">
            <div className="flex shrink-0 items-center justify-between gap-4">
              <span className="flex flex-col gap-0.5">
                <span className="text-[15px] font-semibold text-ink">授权给子代理「{agent.id || "新子代理"}」的工具</span>
                <span className="text-xs text-ink-4">{toolCountLabel(agent.tools)}</span>
              </span>
              <span className="flex items-center gap-2">
                <ToolModeSwitch
                  value={agent.tools}
                  onChange={(tools) => patchAgent(editing, { tools })}
                  catalog={catalog}
                  picking={pickingEmpty}
                  onPicking={setPickingEmpty}
                />
                <button type="button" onClick={() => setPicking(false)} className={primaryButton}>
                  完成
                </button>
              </span>
            </div>
            <ToolPicker
              value={agent.tools}
              onChange={(tools) => patchAgent(editing, { tools })}
              catalog={catalog}
              onOpenMcp={() => guard(onOpenMcp)}
              modeSwitch={false}
              picking={pickingEmpty}
              onPicking={setPickingEmpty}
              compact
            />
          </div>
        </Dialog>
      )}

      {deleting && detail && (
        <Dialog>
          <div role="alertdialog" aria-label="删除这个预设？" className="glass-dialog pop-in flex w-[420px] flex-col gap-3 rounded-2xl border border-[#00000015] bg-white p-6 shadow-[0px_24px_64px_rgba(0,0,0,0.24)]">
            <span className="text-[16px] font-semibold text-ink">删除「{name}」？</span>
            <span className="text-[13px] leading-relaxed text-ink-3">
              删掉 {detail.path?.replace(/^\/Users\/[^/]+/, "~").replace(/\/agent\.yml$/, "/") ?? `~/.dock/presets/${detail.id}/`} 整个目录（含子代理文件）。已经用它开过的会话不受影响。
            </span>
            <div className="mt-2 flex justify-end gap-2">
              <button type="button" onClick={() => setDeleting(false)} className={lightButton}>
                取消
              </button>
              <button
                type="button"
                disabled={saving}
                onClick={remove}
                className="motion-colors flex h-[30px] items-center gap-1.5 rounded-lg bg-[#ff3b30] px-3.5 text-[13px] font-medium text-white hover:bg-[#e0352b]"
              >
                {saving && <LoaderCircle size={13} className="animate-spin" />}
                删除
              </button>
            </div>
          </div>
        </Dialog>
      )}

      {leaving && original && draft && (
        <Dialog>
          <div
            role="alertdialog"
            aria-label="放弃未保存的更改？"
            className="glass-dialog pop-in flex w-[460px] flex-col rounded-2xl border border-[#00000015] bg-white p-6 text-center shadow-[0px_24px_64px_rgba(0,0,0,0.24)]"
          >
            <span className="mx-auto mb-3.5 flex size-12 items-center justify-center rounded-full bg-[#ff950018] text-[#ff9500]">
              <TriangleAlert size={24} />
            </span>
            <span className="text-[17px] font-semibold tracking-[-0.2px] text-ink">{creating ? "放弃这个新预设？" : "放弃未保存的更改？"}</span>
            <span className="mt-2 px-2 text-[13px] leading-relaxed text-ink-3">
              {creating ? "它还没创建，离开后这份草稿就没了。" : `「${name}」有尚未保存的修改，直接离开会丢掉，无法恢复。`}
            </span>
            {!creating && (
              <div className="mt-[18px] flex items-center justify-between gap-3 rounded-xl border border-line-strong bg-[#f5f5f7] px-3.5 py-2.5 text-left">
                <span className="flex shrink-0 items-center gap-2 text-xs font-medium text-ink">
                  <span className="size-2 rounded-full bg-[#ff9500]" />
                  未保存修改项
                </span>
                <span className="truncate text-xs text-ink-4">{changes(original, draft).join(", ")}</span>
              </div>
            )}
            <div className="mt-6 flex items-center justify-between pt-1">
              <button
                type="button"
                onClick={() => {
                  const then = leaving;
                  setLeaving(null);
                  setDraft(original);
                  leave(then);
                }}
                className="motion-colors h-[34px] rounded-lg border border-[#ff3b3030] px-3.5 text-[13px] font-medium text-[#ff3b30] hover:bg-[#ff3b300d]"
              >
                {creating ? "放弃" : "放弃修改"}
              </button>
              <span className="flex items-center gap-2">
                <button
                  type="button"
                  onClick={() => setLeaving(null)}
                  className="motion-colors h-[34px] rounded-lg border border-line-strong bg-[#f5f5f7] px-3.5 text-[13px] font-medium text-ink shadow-sm hover:bg-hover"
                >
                  继续编辑
                </button>
                <button
                  type="button"
                  disabled={saving}
                  onClick={async () => {
                    const then = leaving;
                    setLeaving(null);
                    // 新建的存好就已经切走了（onSaved）；改的存好再去要去的地方。
                    if ((await save()) && !creating) leave(then);
                  }}
                  className={`${primaryButton} h-[34px] px-4`}
                >
                  {creating ? "创建并离开" : "保存并离开"}
                </button>
              </span>
            </div>
          </div>
        </Dialog>
      )}
    </Frame>
  );
}

const lightButton =
  "motion-colors flex h-[30px] items-center gap-1 rounded-lg border border-line-strong bg-white px-3 text-[13px] font-medium text-ink shadow hover:bg-hover";
const primaryButton =
  "motion-colors flex h-[30px] items-center gap-1.5 rounded-lg bg-accent px-3.5 text-[13px] font-medium text-white shadow hover:bg-[#0077ed] active:scale-[0.98] disabled:bg-line-strong disabled:text-ink-4 disabled:shadow-none";

/** 左栏（整页的预设切换器 + 分区导航）+ 右边的配置区。对话框盖住整块。 */
function Frame({ side, children }: { side: ReactNode; children: ReactNode }) {
  return (
    <div className="enter-fade relative flex h-full min-h-0 w-full min-w-0 overflow-hidden bg-white text-ink">
      <aside className="flex w-[232px] shrink-0 flex-col border-r border-line bg-sidebar">{side}</aside>
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">{children}</div>
    </div>
  );
}

/** 盖在编辑器上的对话框（只盖编辑器这一块，不盖整页列表）。 */
function Dialog({ children }: { children: React.ReactNode }) {
  return <div className="enter-fade absolute inset-0 z-[60] flex items-center justify-center bg-[#00000030] backdrop-blur-[3px]">{children}</div>;
}

function Tag({ tone, children }: { tone: "blue" | "gray" | "red" | "violet"; children: React.ReactNode }) {
  const cls = {
    blue: "border-[#d0e4ff] bg-[#eef5ff] text-accent",
    gray: "border-line-strong bg-[#f5f5f7] text-ink-3",
    red: "border-[#ffd0cc] bg-[#fff1f0] text-[#ff3b30]",
    violet: "border-[#e4d9ff] bg-[#f5f3ff] text-[#7c3aed]",
  }[tone];
  return <span className={`shrink-0 rounded-full border px-2 py-0.5 text-[11px] font-medium ${cls}`}>{children}</span>;
}

/** 配置区顶上一行：「预设 › 分区」+ 状态标签 + 操作。整页没有别的标题行。 */
function Header({ crumbs, tag, actions }: { crumbs: string[]; tag?: ReactNode; actions: ReactNode }) {
  return (
    <div className="flex h-[52px] shrink-0 items-center justify-between gap-4 border-b border-line px-6" data-tauri-drag-region>
      <div className="flex min-w-0 items-center gap-2" data-tauri-drag-region>
        {crumbs.map((c, i) => (
          <span key={i} className="flex min-w-0 items-center gap-2">
            {i > 0 && <span className="text-xs text-ink-5">›</span>}
            <span className={`truncate text-[13px] ${i === crumbs.length - 1 ? "font-semibold text-ink" : "text-ink-4"}`}>{c}</span>
          </span>
        ))}
        {tag}
      </div>
      <div className="flex shrink-0 items-center gap-2">{actions}</div>
    </div>
  );
}

function Nav({
  sections,
  section,
  onSection,
  creating,
  visited,
  reviewLabel,
  counts,
  errors,
}: {
  sections: typeof SECTIONS;
  section: Section;
  onSection: (s: Section) => void;
  creating: boolean;
  visited: Set<Section>;
  reviewLabel: string;
  counts: Partial<Record<Section, string>>;
  errors?: Partial<Record<Section, number>>;
}) {
  return (
    <nav className="thin-scroll flex min-h-0 flex-1 flex-col gap-0.5 overflow-y-auto px-2.5 pb-3 pt-1">
      <span className="px-2 py-1 text-[11px] font-semibold tracking-[0.25px] text-ink-4">{creating ? "一步步配" : "分区"}</span>
      {sections.map(({ id, label, icon: Icon }, i) => {
        const on = id === section;
        const err = errors?.[id] ?? 0;
        const count = counts[id];
        const done = creating && visited.has(id) && !on;
        return (
          <button
            key={id}
            type="button"
            onClick={() => onSection(id)}
            className={`motion-colors flex h-[32px] items-center gap-2 rounded-lg px-2 text-left text-[12.5px] ${
              on ? "bg-line-strong font-semibold text-accent shadow" : "font-medium text-ink-2 hover:bg-hover"
            }`}
          >
            {creating ? (
              <span
                className={`flex size-[18px] shrink-0 items-center justify-center rounded-full text-[10px] font-semibold ${
                  on ? "bg-accent text-white" : done ? "bg-[#34c75926] text-[#1f9d47]" : "bg-line-strong text-ink-4"
                }`}
              >
                {done ? <Check size={10} strokeWidth={3} /> : i + 1}
              </span>
            ) : (
              <Icon size={15} className={on ? "text-accent" : "text-ink-3"} />
            )}
            <span className="flex-1 truncate">{id === "review" ? reviewLabel : label}</span>
            {err > 0 ? (
              <span className="pop-in rounded-full bg-[#ff3b30] px-1.5 py-0.5 text-[10.5px] font-semibold leading-none text-white">{err}</span>
            ) : (
              count !== undefined && (
                <span
                  className={`rounded-full px-1.5 py-0.5 text-[10.5px] font-medium leading-none ${
                    on ? "bg-accent text-white" : "bg-line-strong text-ink-3"
                  }`}
                >
                  {count}
                </span>
              )
            )}
          </button>
        );
      })}
    </nav>
  );
}

function RestoreBuiltin({ id, onDone }: { id: string; onDone: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const restore = async () => {
    setBusy(true);
    try {
      await store.deletePreset(id);
      onDone();
    } finally {
      setBusy(false);
    }
  };
  return confirm ? (
    <span className="enter-fade flex shrink-0 items-center gap-2 text-xs">
      丢掉你对它的全部修改？
      <button type="button" onClick={() => setConfirm(false)} className="rounded-md px-2 py-1 font-medium hover:bg-[#fef3c7]">
        取消
      </button>
      <button type="button" disabled={busy} onClick={restore} className="h-7 rounded-md bg-[#d97706] px-2.5 font-semibold text-white hover:bg-[#b45309]">
        恢复内置
      </button>
    </span>
  ) : (
    <button
      type="button"
      onClick={() => setConfirm(true)}
      className="motion-colors h-7 shrink-0 rounded-md border border-[#fcd34d] bg-white px-2.5 text-xs font-semibold text-[#b45309] shadow-[0px_1px_0px_rgba(0,0,0,0.05)] hover:bg-[#fffbeb]"
    >
      恢复内置默认
    </button>
  );
}

function Broken({ detail, onRebuilt }: { detail: PresetDetail; onRebuilt: () => Promise<void> }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const rebuild = async () => {
    setBusy(true);
    setError(null);
    try {
      // 用默认模板重建：只留名字（= id），其余空；工具不限。
      await store.updatePreset(detail.id, { ...BLANK, name: detail.id, icon: null, residentTools: [], onDemandTools: null });
      await onRebuilt();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <main className="flex min-w-0 flex-1 items-center justify-center bg-window p-8">
      <div className="glass-dialog pop-in flex w-[480px] max-w-full flex-col items-center gap-3 rounded-2xl border border-line-strong bg-white p-7 text-center shadow-[0px_8px_28px_rgba(0,0,0,0.06)]">
        <span className="flex size-12 items-center justify-center rounded-2xl bg-[#fff1f0] text-[#ff3b30]">
          <FileWarning size={22} />
        </span>
        <span className="text-[17px] font-semibold text-ink">预设配置文件解析失败</span>
        {detail.path && (
          <span className="flex max-w-full items-center gap-1.5 rounded-md border border-line-strong bg-[#f5f5f7] px-2.5 py-1 font-mono text-[11px] text-ink-3">
            <Folder size={12} className="shrink-0" />
            <span className="truncate">{detail.path.replace(/^\/Users\/[^/]+/, "~")}</span>
          </span>
        )}
        <span className="text-[13px] leading-relaxed text-ink-3">
          Dock 读这个预设的 YAML 时出错，没法显示图形化表单。可以在外部编辑器里修好语法，或者用默认模板重建（原内容会被覆盖）。
        </span>
        <pre className="w-full overflow-x-auto whitespace-pre-wrap rounded-xl bg-[#1c1c1e] p-4 text-left font-mono text-[11.5px] leading-relaxed text-[#ffd60a] select-text">
          <span className="mb-2 block border-b border-[#ffffff1a] pb-2 text-[10.5px] text-[#8e8e93]">YAML 解析错误</span>
          {detail.error}
        </pre>
        {error && <span className="text-xs text-[#ff3b30]">{error}</span>}
        <div className="mt-2 flex items-center gap-2.5">
          <button type="button" disabled={busy} onClick={rebuild} className={`${primaryButton} h-8`}>
            {busy ? <LoaderCircle size={13} className="animate-spin" /> : <RotateCcw size={13} />}
            用默认模板重建
          </button>
          {detail.path && (
            <button type="button" onClick={() => openPath(detail.path!).catch(() => {})} className={`${lightButton} h-8`}>
              <ExternalLink size={13} /> 在外部编辑器打开
            </button>
          )}
        </div>
      </div>
    </main>
  );
}
