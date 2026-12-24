// 预设编辑器里管「范围」的几步：技能、MCP 服务、行为插件与 hooks、开场示例，以及新建时最后的
// 「检查并创建」。名单字段同 Dock 的预设 YAML：`null` = 全部，`[]` = 都不用，数组 = 只用这些。
// 目录（skill/list、mcp/list、plugin/list）只用来勾选；名单里写的名字目录里没有的照样留着、可以去掉
// ——它可能只在某个项目里有。

import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CircleAlert,
  FileText,
  GitFork,
  MessageSquareText,
  Pin,
  Plus,
  Server,
  Sparkles,
  Trash2,
  Wrench,
  X,
  type LucideIcon,
} from "lucide-react";
import { PluginIcon } from "../icons";
import type { CatalogTool, PresetDraft } from "../../model";
import { store, type McpServerInfo } from "../../dock/store";
import { pluginList, skillList, type DiskPlugin, type SkillRow } from "../../dock/settingsApi";
import { presetIcon, ICON_LIBRARY } from "../presetIcon";
import { DetailToggle, ToolInfoRow } from "./ToolDetail";
import { SectionHeader, Segmented, Switch } from "./ui";
import { input, listMatches, scopeLabel, tierOf, toolCountLabel } from "./util";

type Patch = (p: Partial<PresetDraft>) => void;

/** 开场示例最多几条、每条最多几个字（同 Dock 的 MAX_STARTERS / MAX_STARTER_CHARS）。 */
export const MAX_STARTERS = 6;
export const MAX_STARTER_CHARS = 300;

/** 目录读一次，失败了把原因交给界面（远程连接可能没有受信 ticket）。 */
function useCatalog<T>(load: () => Promise<T>): { data: T | null; error: string | null } {
  const [state, setState] = useState<{ data: T | null; error: string | null }>({ data: null, error: null });
  useEffect(() => {
    let live = true;
    load()
      .then((data) => live && setState({ data, error: null }))
      .catch((e) => live && setState({ data: null, error: e instanceof Error ? e.message : String(e) }));
    return () => {
      live = false;
    };
    // 只在打开这一步时读一次。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return state;
}

// ---- 通用：名单勾选 ----

interface ScopeItem {
  id: string;
  label: string;
  hint?: string;
  /** 行尾的小标签（作用域、状态）。 */
  badge?: string;
  /** 灰一点（停用、连不上）。 */
  muted?: boolean;
}

function ScopePicker({
  value,
  onChange,
  items,
  error,
  unit,
  allText,
  noneText,
  pattern = false,
  extra,
  expand,
}: {
  value: string[] | null | undefined;
  onChange: (next: string[] | null) => void;
  items: ScopeItem[] | null;
  error: string | null;
  /** 「技能」「服务」「插件」。 */
  unit: string;
  allText: string;
  noneText: string;
  /** 手写时收 `前缀*`。 */
  pattern?: boolean;
  /** 勾上的行尾多画点东西（MCP 的「常驻」）。 */
  extra?: (id: string) => ReactNode;
  /** 行下面能展开的内容（MCP 服务的工具清单）；`label` 回 null = 这一行不给展开。 */
  expand?: { label: (id: string) => string | null; render: (id: string) => ReactNode };
}) {
  const [picking, setPicking] = useState(false);
  const [opened, setOpened] = useState<ReadonlySet<string>>(() => new Set());
  const flip = (id: string) =>
    setOpened((prev) => {
      const next = new Set(prev);
      if (!next.delete(id)) next.add(id);
      return next;
    });
  const [typed, setTyped] = useState("");
  const list = value ?? null;
  const mode = list === null ? "all" : list.length === 0 && !picking ? "none" : "pick";
  const has = (id: string) => (pattern ? listMatches(list, id) : (list ?? []).includes(id));
  const known = new Set((items ?? []).map((i) => i.id));
  // 名单里有、目录里对不上的：别的项目才有的、手写的前缀、已经删掉的。
  const strays = (list ?? []).filter((e) => !known.has(e) && !(pattern && e.endsWith("*") && (items ?? []).some((i) => listMatches([e], i.id))));
  const toggle = (id: string) => onChange(has(id) ? (list ?? []).filter((e) => e !== id) : [...(list ?? []), id]);
  const add = () => {
    const name = typed.trim();
    if (!name || /\s/.test(name) || (!pattern && name.includes("*"))) return;
    if (!(list ?? []).includes(name)) onChange([...(list ?? []), name]);
    setTyped("");
  };
  const setMode = (m: "all" | "pick" | "none") => {
    setPicking(m === "pick");
    onChange(m === "all" ? null : m === "none" ? [] : list === null ? (items ?? []).map((i) => i.id) : list);
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center justify-between gap-3">
        <span className="text-xs text-ink-4">
          {mode === "all" ? allText : mode === "none" ? noneText : `只用勾上的 ${(list ?? []).length} 个${unit}`}
        </span>
        <Segmented
          value={mode}
          onChange={setMode}
          options={[
            { id: "all", label: `全部${unit}` },
            { id: "pick", label: "只用选中的" },
            { id: "none", label: `不用${unit}` },
          ]}
        />
      </div>
      {error && (
        <div className="flex items-start gap-2 rounded-lg border border-[#ffd0cc] bg-[#fff5f5] px-3 py-2 text-xs text-[#b3261e]">
          <CircleAlert size={14} className="mt-px shrink-0" />
          <span>读不到{unit}目录：{error}。可以在下面手写名字。</span>
        </div>
      )}
      <div className="flex flex-col gap-1.5 rounded-xl border border-line-strong bg-[#fafafc] p-2.5">
        {items === null && !error && <span className="px-1 py-1 text-[12.5px] text-ink-4">正在读取…</span>}
        {items?.length === 0 && <span className="px-1 py-1 text-[12.5px] text-ink-4">这台 Dock 上还没有{unit}。</span>}
        {items?.map((item) => {
          const on = mode === "all" || (mode === "pick" && has(item.id));
          const expandLabel = expand?.label(item.id) ?? null;
          return (
            <div
              key={item.id}
              className={`motion-colors flex flex-col gap-2 rounded-lg border bg-white px-2.5 py-2 ${
                on ? "border-[#0a84ff40]" : "border-line-strong"
              } ${item.muted ? "opacity-70" : ""}`}
            >
              <div className="flex items-center justify-between gap-3">
              <button
                type="button"
                role="checkbox"
                aria-checked={on}
                disabled={mode !== "pick"}
                onClick={() => toggle(item.id)}
                className="flex min-w-0 flex-1 items-center gap-2.5 text-left disabled:cursor-default"
              >
                <span
                  className={`flex size-4 shrink-0 items-center justify-center rounded-sm border transition-colors duration-[var(--dur-fast)] ${
                    on ? (mode === "pick" ? "border-accent bg-accent text-white" : "border-[#aeaeb2] bg-[#aeaeb2] text-white") : "border-[#d1d1d6] bg-white"
                  }`}
                >
                  {on && <Check size={11} strokeWidth={3} />}
                </span>
                <span className="flex min-w-0 flex-col">
                  <span className={`truncate font-mono text-[12.5px] ${on ? "font-semibold text-ink" : "text-ink-2"}`}>{item.label}</span>
                  {item.hint && <span className="truncate text-[11.5px] text-ink-4">{item.hint}</span>}
                </span>
              </button>
              <span className="flex shrink-0 items-center gap-2">
                {expandLabel && <DetailToggle open={opened.has(item.id)} onToggle={() => flip(item.id)} label={expandLabel} />}
                {on && extra?.(item.id)}
                {item.badge && (
                  <span className="rounded-sm bg-[#f2f2f7] px-1.5 py-0.5 text-[10.5px] font-medium text-ink-4">{item.badge}</span>
                )}
              </span>
              </div>
              {expandLabel && opened.has(item.id) && <div className="enter-fade flex flex-col gap-1.5 border-t border-line-soft pt-2">{expand!.render(item.id)}</div>}
            </div>
          );
        })}
        {strays.length > 0 && (
          <div className="flex flex-col gap-1.5 pt-1">
            <span className="px-1 text-[11px] font-semibold text-ink-4">名单里写了、这里没找到（可能只在某个项目里有）</span>
            <div className="flex flex-wrap gap-1.5 px-1">
              {strays.map((e) => (
                <span key={e} className="flex items-center gap-1 rounded-md border border-line-strong bg-white px-2 py-0.5 font-mono text-[11.5px] text-ink-3">
                  {e}
                  <button type="button" title="从名单去掉" onClick={() => onChange((list ?? []).filter((x) => x !== e))} className="text-ink-4 hover:text-ink">
                    <X size={11} />
                  </button>
                </span>
              ))}
            </div>
          </div>
        )}
      </div>
      {mode === "pick" && (
        <div className="flex items-center gap-2">
          <input
            value={typed}
            onChange={(e) => setTyped(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && add()}
            placeholder={pattern ? `手写名字，或以 * 结尾的前缀（如 review-*）` : `手写${unit}名`}
            spellCheck={false}
            className={`${input} h-8 font-mono text-[12px]`}
          />
          <button
            type="button"
            onClick={add}
            disabled={!typed.trim()}
            className="motion-colors flex h-8 shrink-0 items-center gap-1 rounded-lg border border-line-strong bg-white px-3 text-xs font-medium text-ink shadow-sm hover:bg-hover disabled:opacity-40"
          >
            <Plus size={12} /> 加入名单
          </button>
        </div>
      )}
    </div>
  );
}

// ---- 技能 ----

export function SkillsSection({ draft, patch }: { draft: PresetDraft; patch: Patch }) {
  const { data, error } = useCatalog(skillList);
  const items = useMemo<ScopeItem[] | null>(() => {
    if (!data) return null;
    // 同名技能只列一次（项目层的同名会盖住内置 / 用户级）；用户关掉的谁也用不了，不列。
    const seen = new Set<string>();
    return data
      .filter((s) => s.enabled && !s.shadowed && seen.has(s.name) === false && seen.add(s.name))
      .map((s: SkillRow) => ({
        id: s.name,
        label: s.name,
        hint: s.description,
        badge: s.project ? `项目 ${s.project.split("/").pop()}` : s.scope,
      }));
  }, [data]);
  return (
    <>
      <SectionHeader
        title="技能 (Skills)"
        subtitle="这个预设能看到、能加载哪些技能。没开的不进技能目录，模型加载会被拒；你自己敲 /名字 不受限"
      />
      <ScopePicker
        value={draft.skills}
        onChange={(skills) => patch({ skills })}
        items={items}
        error={error}
        unit="技能"
        allText="全部技能都可用，以后新装的也算"
        noneText="不给技能目录：模型看不到、也加载不了任何技能"
        pattern
      />
    </>
  );
}

// ---- MCP 服务 ----

const MCP_STATUS: Record<McpServerInfo["status"], string> = {
  connected: "已连接",
  failed: "连不上",
  needs_auth: "待登录",
  disabled: "已停用",
};

export function McpSection({ draft, patch }: { draft: PresetDraft; patch: Patch }) {
  const { data, error } = useCatalog(store.mcpList);
  // 各服务的工具（描述 + 参数）：只有连上、开着的工具在工具表里。
  const { data: catalog } = useCatalog(() => store.toolCatalog(true));
  const toolsOf = (server: string): CatalogTool[] =>
    (catalog ?? []).filter((t) => t.kind === "mcp" && t.server === server);
  const expand = {
    label: (server: string) => {
      const n = toolsOf(server).length;
      return n ? `${n} 个工具的描述与参数` : null;
    },
    render: (server: string) =>
      toolsOf(server).map((t) => <ToolInfoRow key={t.name} tool={t} name={t.name.replace(`mcp_${server}__`, "")} />),
  };
  const items = useMemo<ScopeItem[] | null>(
    () =>
      data &&
      data.map((s) => ({
        id: s.name,
        label: s.name,
        hint: s.detail || `${s.enabledToolCount} / ${s.toolCount} 个工具开着`,
        badge: MCP_STATUS[s.status],
        muted: s.status !== "connected",
      })),
    [data],
  );
  const resident = draft.residentTools ?? [];
  const pin = (server: string) => `mcp_${server}__*`;
  const extra = (server: string) => {
    const on = resident.includes(pin(server));
    return (
      <button
        type="button"
        aria-pressed={on}
        title={on ? "这台服务的工具直接进工具表；点一下改回按需" : "默认按需：模型用 search_tool 找。点一下让它的工具常驻工具表"}
        onClick={() =>
          patch({ residentTools: on ? resident.filter((e) => e !== pin(server)) : [...resident, pin(server)] })
        }
        className={`motion-colors flex items-center gap-1 rounded-md px-2 py-0.5 text-[10.5px] font-medium ${
          on ? "bg-[#0a84ff1a] text-accent" : "bg-[#f2f2f7] text-ink-4 hover:text-ink"
        }`}
      >
        <Pin size={10} />
        {on ? "常驻" : "按需"}
      </button>
    );
  };
  return (
    <>
      <SectionHeader
        title="MCP 服务"
        subtitle="这个预设能用哪些外部服务的工具。名单外的服务连着也不提、搜不到、调了被挡"
        actions={
          <button
            type="button"
            onClick={() => window.dispatchEvent(new CustomEvent("dock:open-settings", { detail: "mcp" }))}
            className="shrink-0 text-xs text-accent hover:underline"
          >
            管理 MCP 服务 →
          </button>
        }
      />
      <ScopePicker
        value={draft.mcpServers}
        onChange={(mcpServers) => patch({ mcpServers })}
        items={items}
        error={error}
        unit="服务"
        allText="全部开着的 MCP 服务都可用，以后新加的也算"
        noneText="不用任何 MCP 服务"
        extra={extra}
        expand={expand}
      />
      <span className="text-[11.5px] text-ink-4">
        MCP 工具默认按需（经 search_tool 找到再调）；高频的服务可以设成「常驻」，代价是每轮都随工具表发送。
      </span>
    </>
  );
}

// ---- 行为插件与 hooks ----

export function PluginsSection({ draft, patch }: { draft: PresetDraft; patch: Patch }) {
  const { data, error } = useCatalog(pluginList);
  const items = useMemo<ScopeItem[] | null>(() => {
    if (!data) return null;
    const seen = new Set<string>();
    return data.disk
      // Dock 自带的策略（系统提示、规约、记忆…）不归预设名单管，每个预设里都在：不列出来勾。
      .filter((p: DiskPlugin) => !p.policy)
      .filter((p: DiskPlugin) => !seen.has(p.id) && !!seen.add(p.id))
      .map((p) => ({
        id: p.id,
        label: p.id,
        hint: p.purpose || p.name,
        badge: p.scope === "project" ? `项目 ${p.project?.split("/").pop() ?? ""}` : p.enabled ? "用户级" : "用户级 · 停用",
        muted: !p.enabled,
      }));
  }, [data]);
  const hooksOn = draft.hooks !== false;
  return (
    <>
      <SectionHeader
        title="行为插件与 hooks"
        subtitle="改 agent 行为的插件（拦工具调用、回合结束自检、每步提醒…）只在绑了它的预设里生效。Dock 自带的策略插件不在这里选，每个预设里都在"
        actions={
          <button
            type="button"
            onClick={() => window.dispatchEvent(new CustomEvent("dock:open-plugins"))}
            className="shrink-0 text-xs text-accent hover:underline"
          >
            管理插件 →
          </button>
        }
      />
      <ScopePicker
        value={draft.plugins}
        onChange={(plugins) => patch({ plugins })}
        items={items}
        error={error}
        unit="插件"
        allText="全部已加载的插件都在这个预设里生效"
        noneText="一个插件都不挂：它们的钩子不跑、工具叫不到"
      />
      <div className="flex items-center justify-between gap-4 rounded-xl border border-line-strong bg-white p-4 shadow-[0px_1px_0px_rgba(0,0,0,0.05)]">
        <span className="flex flex-col gap-0.5">
          <span className="text-[13px] font-semibold text-ink">Claude Code / Codex 格式的 hooks</span>
          <span className="text-[11.5px] text-ink-4">
            {hooksOn
              ? "跑：用户目录和项目里配的 command hook（PreToolUse、Stop…）照常生效"
              : "不跑：这个预设的会话里一条 hook 都不执行，也不问项目 hooks 的信任"}
          </span>
        </span>
        <Switch on={hooksOn} onChange={(v) => patch({ hooks: v ? null : false })} label="运行 hooks" />
      </div>
      <span className="text-[11.5px] text-ink-4">插件本身的启停、信任在侧栏「插件」里管；这里只定它在哪些预设里生效。子代理跟所属预设走。</span>
    </>
  );
}

// ---- 开场示例 ----

export function StartersSection({ draft, patch }: { draft: PresetDraft; patch: Patch }) {
  const list = draft.starters ?? [];
  const set = (next: string[]) => patch({ starters: next });
  const move = (i: number, d: -1 | 1) => {
    const next = [...list];
    [next[i], next[i + d]] = [next[i + d], next[i]];
    set(next);
  };
  return (
    <>
      <SectionHeader
        title="开场示例"
        subtitle="新对话页选中这个预设时给的几条示例提问。点一下填进输入框，不会直接发出去"
        actions={
          <button
            type="button"
            disabled={list.length >= MAX_STARTERS}
            onClick={() => set([...list, ""])}
            className="motion-colors flex h-8 shrink-0 items-center gap-1.5 rounded-lg bg-ink px-3.5 text-[12.5px] font-medium text-white shadow hover:bg-ink-2 disabled:opacity-40"
          >
            <Plus size={13} />
            加一条
          </button>
        }
      />
      <div className="flex max-w-[800px] flex-col gap-2.5">
        {list.length === 0 && (
          <div className="enter-fade flex flex-col items-center gap-2 rounded-xl border border-dashed border-[#d1d1d6] px-6 py-8 text-center">
            <span className="text-[13px] font-semibold text-ink">还没有开场示例</span>
            <span className="text-xs text-ink-4">写两三条最常见的用法，别人一看就知道这个 Agent 能干什么。最多 {MAX_STARTERS} 条。</span>
          </div>
        )}
        {list.map((text, i) => {
          const chars = [...text].length;
          const over = chars > MAX_STARTER_CHARS;
          return (
            <div key={i} className="enter-up flex items-center gap-2">
              <span className="w-5 shrink-0 text-right font-mono text-[11px] text-ink-4">{i + 1}</span>
              <input
                value={text}
                onChange={(e) => set(list.map((t, j) => (j === i ? e.target.value : t)))}
                placeholder="如：审一下 main 上最新的提交，按严重程度列问题"
                className={`${input} ${over ? "border-[#ff3b30]" : ""}`}
              />
              <span className={`w-14 shrink-0 text-right font-mono text-[11px] ${over ? "text-[#ff3b30]" : "text-ink-4"}`}>
                {chars}/{MAX_STARTER_CHARS}
              </span>
              <button type="button" title="上移" disabled={i === 0} onClick={() => move(i, -1)} className="text-ink-4 hover:text-ink disabled:opacity-30">
                <ArrowUp size={14} />
              </button>
              <button type="button" title="下移" disabled={i === list.length - 1} onClick={() => move(i, 1)} className="text-ink-4 hover:text-ink disabled:opacity-30">
                <ArrowDown size={14} />
              </button>
              <button type="button" title="删除" onClick={() => set(list.filter((_, j) => j !== i))} className="text-[#ff3b30] hover:opacity-70">
                <Trash2 size={14} />
              </button>
            </div>
          );
        })}
        {list.some((t) => t.trim()) && (
          <div className="mt-2 flex flex-col gap-2 rounded-xl border border-line-strong bg-[#fafafc] p-3.5">
            <span className="text-[11.5px] font-medium text-ink-4">新对话页上看起来是这样</span>
            <div className="flex flex-wrap gap-1.5">
              {list
                .filter((t) => t.trim())
                .map((t, i) => (
                  <span key={i} className="max-w-[320px] truncate rounded-full border border-line-strong bg-white px-3 py-1 text-xs text-ink-2">
                    {t.trim()}
                  </span>
                ))}
            </div>
          </div>
        )}
      </div>
    </>
  );
}

// ---- 检查并创建 / 概览 ----

export type ReviewTarget = "basic" | "prompt" | "tools" | "skills" | "mcp" | "plugins" | "agents" | "starters";

export function ReviewSection({
  draft,
  creating,
  scopes,
  problems,
  onSection,
}: {
  draft: PresetDraft;
  creating: boolean;
  /** 网关认不认技能 / MCP / 插件 / 开场示例。 */
  scopes: boolean;
  /** 还要改的地方（校验没过的）。 */
  problems: { section: ReviewTarget; text: string }[];
  onSection: (s: ReviewTarget) => void;
}) {
  const Icon = (draft.icon && ICON_LIBRARY.find((i) => i.name === draft.icon)?.icon) || presetIcon(null);
  const onDemand = (draft.onDemandTools ?? []).length;
  const resident = (draft.tools ?? []).filter((t) => tierOf(t, draft.residentTools, draft.onDemandTools) === "resident").length;
  const rows: { id: ReviewTarget; icon: LucideIcon; label: string; value: string; show?: boolean }[] = [
    {
      id: "prompt",
      icon: FileText,
      label: "角色提示词",
      value: draft.persona.trim()
        ? `${[...draft.persona].length} 字 · ${draft.replacePrompt ? "整份替换系统提示" : "追加在 Dock 系统提示之后"}`
        : "没写（只用 Dock 的系统提示）",
    },
    {
      id: "tools",
      icon: Wrench,
      label: "工具",
      value:
        draft.tools === null
          ? `全部工具 · 按需名单 ${onDemand} 项`
          : `${toolCountLabel(draft.tools)}${draft.tools.length ? ` · ${resident} 个常驻` : ""}`,
    },
    { id: "skills", icon: Sparkles, label: "技能", value: scopeLabel(draft.skills, "全部技能", "技能"), show: scopes },
    { id: "mcp", icon: Server, label: "MCP 服务", value: scopeLabel(draft.mcpServers, "全部开着的服务", "服务"), show: scopes },
    {
      id: "plugins",
      icon: PluginIcon,
      label: "行为插件",
      value: `${scopeLabel(draft.plugins, "全部已加载的插件", "插件")} · hooks ${draft.hooks === false ? "不跑" : "照常跑"}`,
      show: scopes,
    },
    {
      id: "agents",
      icon: GitFork,
      label: "子代理",
      value: draft.agents.length
        ? draft.agents.map((a) => `${a.id || "（未命名）"}${a.readOnly ? "（只读）" : ""}`).join("、")
        : "没有",
    },
    {
      id: "starters",
      icon: MessageSquareText,
      label: "开场示例",
      value: (draft.starters ?? []).filter((t) => t.trim()).length ? `${(draft.starters ?? []).filter((t) => t.trim()).length} 条` : "没有",
      show: scopes,
    },
  ];
  return (
    <>
      <SectionHeader
        title={creating ? "检查并创建" : "概览"}
        subtitle={
          creating
            ? "一页看完整份配置。点「创建预设」才写盘：写进 ~/.dock/presets/<自动编号>/，子代理各一个文件"
            : "整份配置一页看完；点每行右边去改那一步"
        }
      />
      {problems.length > 0 && (
        <div className="enter-fade flex flex-col gap-1.5 rounded-xl border border-[#ffd0cc] bg-[#fff5f5] px-4 py-3">
          <span className="flex items-center gap-2 text-[13px] font-semibold text-[#d70015]">
            <CircleAlert size={16} className="shrink-0" />
            还有 {problems.length} 处要改
          </span>
          {problems.map((p, i) => (
            <button key={i} type="button" onClick={() => onSection(p.section)} className="text-left text-xs text-[#b3261e] hover:underline">
              · {p.text}
            </button>
          ))}
        </div>
      )}
      <div className="flex max-w-[860px] flex-col overflow-hidden rounded-xl border border-line-strong bg-white shadow-[0px_1px_0px_rgba(0,0,0,0.05)]">
        <button type="button" onClick={() => onSection("basic")} className="motion-colors flex items-center gap-3.5 border-b border-line-soft p-4 text-left hover:bg-[#fafafc]">
          <span className="flex size-10 shrink-0 items-center justify-center rounded-[10px] bg-accent text-white shadow">
            <Icon size={20} />
          </span>
          <span className="flex min-w-0 flex-1 flex-col gap-0.5">
            <span className="truncate text-[15px] font-semibold text-ink">{draft.name.trim() || "（还没起名）"}</span>
            <span className="truncate text-[12.5px] text-ink-4">{draft.description.trim() || "没写一句话描述"}</span>
          </span>
          <span className="shrink-0 text-xs text-accent">修改</span>
        </button>
        {rows
          .filter((r) => r.show !== false)
          .map(({ id, icon: RowIcon, label, value }) => (
            <button
              key={id}
              type="button"
              onClick={() => onSection(id)}
              className="motion-colors flex items-center gap-3 border-b border-line-soft px-4 py-3 text-left last:border-b-0 hover:bg-[#fafafc]"
            >
              <RowIcon size={15} className="shrink-0 text-ink-3" />
              <span className="w-[84px] shrink-0 text-[12.5px] font-medium text-ink-2">{label}</span>
              <span className="min-w-0 flex-1 truncate text-[12.5px] text-ink-3">{value}</span>
              <span className="shrink-0 text-xs text-accent">修改</span>
            </button>
          ))}
      </div>
    </>
  );
}
