// 预设的协作方式：分组 / 共享状态的编辑、按配置画的协作图、第一次采样的完整上下文。
// 图和上下文都只读当前草稿（含没保存的改动），不写死任何角色。

import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Brain,
  ChevronRight,
  CircleAlert,
  Copy,
  Crown,
  Eye,
  FileText,
  FolderOpen,
  LoaderCircle,
  MessageSquare,
  Pin,
  Plus,
  RefreshCw,
  Trash2,
  Users,
  Wrench,
  type LucideIcon,
} from "lucide-react";
import type { PresetDraft, PresetPreview, SharedStateDraft, SubagentDraft, TeamDraft } from "../../model";
import { store, useApp } from "../../dock/store";
import { SectionHeader, Segmented } from "./ui";
import { collabProblems, input, MAIN_OWNER, promptPartLabel, reminderTitle } from "./util";
import { ld } from "../../dock/colors";

type Patch = (p: Partial<PresetDraft>) => void;

const canTask = (tools: string[] | null) => tools === null || tools.includes("task");
const canReply = (tools: string[] | null) => tools === null || tools.includes("send_message");

// ---- 分组与共享状态（子代理那一步里编辑） ----

export function CollabEditor({ draft, patch }: { draft: PresetDraft; patch: Patch }) {
  const teams = draft.teams ?? [];
  const shared = draft.sharedState ?? [];
  const roles = draft.agents.map((a) => a.id).filter(Boolean);
  const problems = collabProblems(draft);
  const setTeam = (i: number, p: Partial<TeamDraft>) => patch({ teams: teams.map((t, j) => (j === i ? { ...t, ...p } : t)) });
  const setShared = (i: number, p: Partial<SharedStateDraft>) =>
    patch({ sharedState: shared.map((s, j) => (j === i ? { ...s, ...p } : s)) });
  const teamOf = (role: string) => teams.findIndex((t) => t.members.includes(role));

  return (
    <div className="flex max-w-[920px] flex-col gap-5">
      <SectionHeader
        title="协作方式"
        subtitle="同组的子代理能直接 send_message 互相转交；共享状态写明谁来写、大家读哪里。两样都会写进主代理和子代理的系统提示"
        actions={
          <button
            type="button"
            disabled={roles.length < 2}
            onClick={() => patch({ teams: [...teams, { name: `组${teams.length + 1}`, members: [], hub: null, note: "" }] })}
            className="motion-colors flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-line-strong bg-white px-3 text-[12.5px] font-medium text-ink-2 hover:bg-hover disabled:opacity-40"
          >
            <Users size={13} /> 新建分组
          </button>
        }
      />
      {teams.length === 0 && (
        <span className="text-xs text-ink-4">
          还没有分组：子代理只和主代理说话。把要互相配合的角色编成一组，`task` 派它们时会自动入组。
        </span>
      )}
      {teams.map((t, i) => (
        <div key={i} className="enter-up flex flex-col gap-3 rounded-xl border border-line-strong bg-white p-4 shadow">
          <div className="flex items-center gap-2">
            <Users size={15} className="shrink-0 text-accent" />
            <input
              value={t.name}
              onChange={(e) => setTeam(i, { name: e.target.value })}
              placeholder="组名"
              className={`${input} h-8 !w-[220px] shrink-0 font-medium`}
            />
            <select
              value={t.hub ?? ""}
              onChange={(e) => setTeam(i, { hub: e.target.value || null })}
              className={`${input} h-8 !w-[220px] shrink-0`}
              aria-label="枢纽"
            >
              <option value="">没有枢纽（组内自由互发）</option>
              {t.members.map((m) => (
                <option key={m} value={m}>
                  枢纽：{m}
                </option>
              ))}
            </select>
            <span className="flex-1" />
            <button
              type="button"
              onClick={() => patch({ teams: teams.filter((_, j) => j !== i) })}
              className="motion-colors flex size-7 items-center justify-center rounded-md text-ink-4 hover:bg-[#fff5f5] hover:text-[#ff3b30]"
              aria-label="删除分组"
            >
              <Trash2 size={14} />
            </button>
          </div>
          <div className="flex flex-wrap gap-1.5">
            {roles.map((r) => {
              const at = teamOf(r);
              const on = at === i;
              const taken = at >= 0 && !on;
              return (
                <button
                  key={r}
                  type="button"
                  disabled={taken}
                  title={taken ? `已在组「${teams[at].name}」里（一个角色只能在一组）` : undefined}
                  onClick={() =>
                    setTeam(i, {
                      members: on ? t.members.filter((m) => m !== r) : [...t.members, r],
                      hub: on && t.hub === r ? null : t.hub,
                    })
                  }
                  className={`motion-colors h-7 rounded-full border px-3 text-xs font-medium disabled:cursor-not-allowed disabled:opacity-40 ${
                    on ? "border-accent bg-accent text-white" : "border-line-strong bg-white text-ink-2 hover:bg-hover"
                  }`}
                >
                  {r}
                </button>
              );
            })}
          </div>
          <input
            value={t.note ?? ""}
            onChange={(e) => setTeam(i, { note: e.target.value })}
            placeholder="一句话说这组怎么配合（会写进提示词），比如：每一跳的结论直接发给枢纽"
            className={`${input} h-8`}
          />
        </div>
      ))}

      <div className="flex items-center justify-between border-t border-line-soft pt-4">
        <span className="flex flex-col gap-0.5">
          <span className="text-[13px] font-semibold text-ink">共享状态</span>
          <span className="text-xs text-ink-4">
            工作区里的文件 / 目录，或工作区记忆里的一篇笔记。记忆开着时，笔记的最新标题每一步都会随记忆索引送到所有代理。
          </span>
        </span>
        <button
          type="button"
          onClick={() => patch({ sharedState: [...shared, { path: "", owner: null, note: "" }] })}
          className="motion-colors flex h-8 shrink-0 items-center gap-1.5 rounded-lg border border-line-strong bg-white px-3 text-[12.5px] font-medium text-ink-2 hover:bg-hover"
        >
          <Plus size={13} /> 加一条
        </button>
      </div>
      {shared.map((s, i) => {
        const kind = s.memory != null && s.path == null ? "memory" : "path";
        return (
          <div key={i} className="enter-up flex flex-col gap-2 rounded-xl border border-line-strong bg-white p-3.5 shadow">
            <div className="flex items-center gap-2">
              <div className="w-[150px] shrink-0">
                <Segmented
                  size="sm"
                  value={kind}
                  onChange={(k) =>
                    setShared(i, k === "memory" ? { memory: s.path ?? "", path: null } : { path: s.memory ?? "", memory: null })
                  }
                  options={[
                    { id: "path", label: "文件" },
                    { id: "memory", label: "记忆笔记" },
                  ]}
                />
              </div>
              <input
                value={(kind === "memory" ? s.memory : s.path) ?? ""}
                onChange={(e) => setShared(i, kind === "memory" ? { memory: e.target.value } : { path: e.target.value })}
                placeholder={kind === "memory" ? "笔记文件名，如 warden-findings" : "工作区里的相对路径，如 .dock/warden/STATE.md"}
                className={`${input} h-8 !w-auto min-w-0 flex-1 font-mono text-[12.5px]`}
              />
              <select
                value={s.owner ?? ""}
                onChange={(e) => setShared(i, { owner: e.target.value || null })}
                className={`${input} h-8 !w-[150px] shrink-0`}
                aria-label="谁来写"
              >
                <option value="">谁都可以写</option>
                <option value={MAIN_OWNER}>主代理写</option>
                {roles.map((r) => (
                  <option key={r} value={r}>
                    {r} 写
                  </option>
                ))}
              </select>
              <button
                type="button"
                onClick={() => patch({ sharedState: shared.filter((_, j) => j !== i) })}
                className="motion-colors flex size-7 shrink-0 items-center justify-center rounded-md text-ink-4 hover:bg-[#fff5f5] hover:text-[#ff3b30]"
                aria-label="删除这条共享状态"
              >
                <Trash2 size={14} />
              </button>
            </div>
            <input
              value={s.note ?? ""}
              onChange={(e) => setShared(i, { note: e.target.value })}
              placeholder="它放什么、怎么用（会写进提示词）"
              className={`${input} h-8`}
            />
          </div>
        );
      })}
      {problems.length > 0 && (
        <div className="enter-fade flex flex-col gap-1 rounded-lg border border-[#ffd0cc] bg-[#fff5f5] px-3 py-2 text-xs text-[#b3261e]">
          {problems.map((p, i) => (
            <span key={i}>· {p}</span>
          ))}
        </div>
      )}
    </div>
  );
}

// ---- 协作图 ----

interface Edge {
  d: string;
  kind: "task" | "reply" | "hub" | "peer" | "write";
  label?: { x: number; y: number; text: string };
}

/** 一张图：主代理在上，组（虚线框）和单干的角色在下，共享状态在右上。点角色看它的第一次采样。 */
export function CollabDiagram({
  draft,
  icon: Icon,
  selected,
  onSelect,
}: {
  draft: PresetDraft;
  icon: LucideIcon;
  /** 正在看谁的第一次采样（`null` = 主代理）。 */
  selected: string | null;
  onSelect: (role: string | null) => void;
}) {
  const box = useRef<HTMLDivElement>(null);
  const nodes = useRef(new Map<string, HTMLElement>());
  const [edges, setEdges] = useState<Edge[]>([]);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const marker = useId().replace(/:/g, "");

  const agents = draft.agents.filter((a) => a.id);
  const teams = (draft.teams ?? []).filter((t) => t.members.some((m) => agents.some((a) => a.id === m)));
  const grouped = new Set(teams.flatMap((t) => t.members));
  const loners = agents.filter((a) => !grouped.has(a.id));
  const shared = (draft.sharedState ?? []).filter((s) => (s.path ?? s.memory ?? "").trim());
  const byId = new Map(agents.map((a) => [a.id, a]));
  const mainTasks = canTask(draft.tools);

  const reg = (key: string) => (el: HTMLElement | null) => {
    if (el) nodes.current.set(key, el);
    else nodes.current.delete(key);
  };

  // 版面一变（窗口宽度、名册、分组）就按 DOM 实际位置重算连线。
  const layoutKey = JSON.stringify([agents.map((a) => [a.id, a.tools, a.keepAlive, a.readOnly]), teams, shared, draft.tools]);
  const measure = useCallback(() => {
    const root = box.current;
    if (!root) return;
    const base = root.getBoundingClientRect();
    const rect = (key: string) => {
      const el = nodes.current.get(key);
      if (!el) return null;
      const r = el.getBoundingClientRect();
      // 图比面板宽时横向滚动：连线画在滚动内容的坐标里。
      return { x: r.left - base.left + root.scrollLeft, y: r.top - base.top + root.scrollTop, w: r.width, h: r.height };
    };
    const out: Edge[] = [];
    const main = rect("main");
    if (main) {
      const targets: { key: string; reply: boolean }[] = [
        ...teams.map((t, i) => ({
          key: `team:${i}`,
          reply: t.members.some((m) => canReply(byId.get(m)?.tools ?? null)),
        })),
        ...loners.map((a) => ({ key: `role:${a.id}`, reply: canReply(a.tools) })),
      ];
      for (const t of targets) {
        const r = rect(t.key);
        if (!r) continue;
        const mx = main.x + main.w / 2;
        const tx = r.x + r.w / 2;
        const y0 = main.y + main.h;
        const y1 = r.y;
        const mid = (y0 + y1) / 2;
        if (mainTasks) out.push({ d: `M ${mx - 5} ${y0} C ${mx - 5} ${mid}, ${tx - 5} ${mid}, ${tx - 5} ${y1 - 2}`, kind: "task" });
        if (t.reply) out.push({ d: `M ${tx + 5} ${y1} C ${tx + 5} ${mid}, ${mx + 5} ${mid}, ${mx + 5} ${y0 + 2}`, kind: "reply" });
      }
    }
    teams.forEach((t) => {
      const hub = t.hub ? rect(`role:${t.hub}`) : null;
      const members = t.members.filter((m) => m !== t.hub);
      if (hub) {
        // 枢纽在组里单独一行，组员一行排在下面：每人一条从头顶进枢纽底边，落点沿底边摊开。
        const n = members.length;
        members.forEach((m, k) => {
          const r = rect(`role:${m}`);
          if (!r) return;
          const x0 = r.x + r.w / 2;
          const y0 = r.y;
          const x1 = hub.x + hub.w * (n > 1 ? 0.15 + (0.7 * k) / (n - 1) : 0.5);
          const y1 = hub.y + hub.h;
          const mid = (y0 + y1) / 2;
          out.push({ d: `M ${x0} ${y0} C ${x0} ${mid}, ${x1} ${mid}, ${x1} ${y1 + 2}`, kind: "hub" });
        });
      } else if (t.members.length >= 2) {
        // 没有枢纽：组内自由互发，画一条贯穿全组的双向虚线。
        const rs = t.members.map((m) => rect(`role:${m}`)).filter((r): r is NonNullable<typeof r> => !!r);
        if (rs.length >= 2) {
          const y = Math.max(...rs.map((r) => r.y + r.h)) + 12;
          const xs = rs.map((r) => r.x + r.w / 2);
          out.push({ d: `M ${Math.min(...xs)} ${y} L ${Math.max(...xs)} ${y}`, kind: "peer" });
        }
      }
    });
    // 每个写入人一条线，连到它负责的那几条的中间（一人写好几份时不画一把扇子）。
    const owned = new Map<string, number[]>();
    shared.forEach((s, i) => {
      if (s.owner) owned.set(s.owner, [...(owned.get(s.owner) ?? []), i]);
    });
    for (const [owner, items] of owned) {
      const rs = items.map((i) => rect(`shared:${i}`)).filter((r): r is NonNullable<typeof r> => !!r);
      const from = rect(owner === MAIN_OWNER ? "main" : `role:${owner}`);
      if (!rs.length || !from) continue;
      const x1 = Math.min(...rs.map((r) => r.x));
      const y1 = (Math.min(...rs.map((r) => r.y)) + Math.max(...rs.map((r) => r.y + r.h))) / 2;
      const isMain = owner === MAIN_OWNER;
      const x0 = from.x + from.w;
      const y0 = from.y + from.h / 2;
      out.push({
        d: isMain
          ? `M ${x0} ${y0} C ${x0 + 30} ${y0}, ${x1 - 30} ${y1}, ${x1 - 3} ${y1}`
          : `M ${x0} ${y0} C ${x0 + 60} ${y0}, ${x1 - 60} ${y1}, ${x1 - 3} ${y1}`,
        kind: "write",
      });
    }
    setEdges(out);
    setSize({ w: root.scrollWidth, h: root.scrollHeight });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [layoutKey]);

  useLayoutEffect(() => {
    measure();
    const root = box.current;
    if (!root) return;
    const ro = new ResizeObserver(() => measure());
    ro.observe(root);
    return () => ro.disconnect();
  }, [measure]);

  const stroke: Record<Edge["kind"], string> = {
    task: ld("#1d1d1f", "#e5e5ea"),
    reply: "#007aff",
    hub: "#af52de",
    peer: "#af52de",
    write: "#8e8e93",
  };

  return (
    <div className="flex flex-col gap-3">
      <div ref={box} onScroll={measure} className="thin-scroll relative overflow-x-auto rounded-xl border border-line-strong bg-[#fbfbfd] px-6 pb-8 pt-6">
        <svg className="pointer-events-none absolute left-0 top-0" width={size.w} height={size.h} aria-hidden>
          <defs>
            {Object.entries(stroke).map(([k, c]) => (
              <marker key={k} id={`${marker}-${k}`} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse">
                <path d="M 0 0 L 10 5 L 0 10 z" fill={c} />
              </marker>
            ))}
          </defs>
          {edges.map((e, i) => (
            <path
              key={`${layoutKey.length}-${i}`}
              d={e.d}
              fill="none"
              stroke={stroke[e.kind]}
              strokeWidth={e.kind === "task" ? 1.6 : 1.4}
              strokeOpacity={e.kind === "write" ? 0.7 : 0.9}
              className={e.kind === "task" ? "collab-draw" : e.kind === "write" ? undefined : "collab-flow"}
              strokeDasharray={e.kind === "write" ? "2 4" : undefined}
              markerEnd={`url(#${marker}-${e.kind})`}
              markerStart={e.kind === "peer" ? `url(#${marker}-${e.kind})` : undefined}
            />
          ))}
        </svg>

        <div className="relative flex w-max min-w-full items-start justify-center gap-10">
          <button
            ref={reg("main")}
            type="button"
            onClick={() => onSelect(null)}
            className={`motion-colors flex min-w-[220px] items-center gap-3 rounded-2xl border-2 bg-white px-4 py-3 text-left shadow ${
              selected === null ? "border-accent ring-4 ring-accent/15" : "border-[#1d1d1f] hover:border-accent"
            }`}
          >
            <span className="flex size-10 shrink-0 items-center justify-center rounded-xl bg-accent text-white shadow">
              <Icon size={20} />
            </span>
            <span className="flex min-w-0 flex-col">
              <span className="truncate text-[15px] font-semibold text-ink">{draft.name.trim() || "主代理"}</span>
              <span className="truncate text-[11.5px] text-ink-4">
                主代理{mainTasks ? " · 派活 / 汇总" : " · 不能派活（没有 task）"}
              </span>
            </span>
          </button>
          {shared.length > 0 && (
            <div className="flex min-w-[240px] max-w-[340px] flex-col gap-1.5 rounded-xl border border-[#c7c7cc] bg-white p-3 shadow-sm">
              <span className="flex items-center gap-1.5 text-[11.5px] font-semibold text-ink-3">
                <FolderOpen size={13} /> 共享状态
              </span>
              {shared.map((s, i) => {
                const memory = !s.path && !!s.memory;
                return (
                  <span
                    key={i}
                    ref={reg(`shared:${i}`)}
                    className="flex items-center gap-1.5 rounded-md bg-[#f5f5f7] px-2 py-1 text-[11.5px] text-ink-2"
                    title={s.note || undefined}
                  >
                    {memory ? <Brain size={12} className="shrink-0 text-[#af52de]" /> : <FileText size={12} className="shrink-0 text-ink-4" />}
                    <span className="truncate font-mono">{memory ? `[[${s.memory}]]` : s.path}</span>
                    <span className="ml-auto shrink-0 text-[10.5px] text-ink-4">
                      {s.owner ? `${s.owner === MAIN_OWNER ? "主代理" : s.owner} 写` : "共写"}
                    </span>
                  </span>
                );
              })}
            </div>
          )}
        </div>

        <div className="relative mt-20 flex w-max min-w-full flex-wrap items-start justify-center gap-x-6 gap-y-10">
          {teams.map((t, i) => (
            <div
              key={`team-${i}`}
              ref={reg(`team:${i}`)}
              className={`flex flex-col gap-2 rounded-2xl border-2 border-dashed border-[#af52de]/50 bg-[#af52de]/[0.04] px-3 pt-2 ${t.hub ? "pb-3" : "pb-8"}`}
            >
              <span className="flex items-center gap-1.5 text-[11.5px] font-semibold text-[#8e44ad]">
                <Users size={12} /> 组「{t.name || "未命名"}」
                {t.hub ? <span className="font-normal text-[#8e44ad]/80">· 结论交给 {t.hub}</span> : <span className="font-normal text-[#8e44ad]/80">· 组内互发</span>}
              </span>
              {t.hub && byId.get(t.hub) && (
                <div className="flex justify-center">
                  <RoleNode agent={byId.get(t.hub)!} hub selected={selected === t.hub} onSelect={onSelect} nodeRef={reg(`role:${t.hub}`)} />
                </div>
              )}
              <div className={`flex gap-2 ${t.hub ? "mt-12" : ""}`}>
                {t.members
                  .filter((m) => m !== t.hub)
                  .map((m) => byId.get(m))
                  .filter((a): a is SubagentDraft => !!a)
                  .map((a) => (
                    <RoleNode
                      key={a.id}
                      agent={a}
                      hub={false}
                      compact={t.members.length > 5}
                      selected={selected === a.id}
                      onSelect={onSelect}
                      nodeRef={reg(`role:${a.id}`)}
                    />
                  ))}
              </div>
            </div>
          ))}
          {loners.map((a) => (
            <RoleNode key={a.id} agent={a} hub={false} selected={selected === a.id} onSelect={onSelect} nodeRef={reg(`role:${a.id}`)} />
          ))}
          {agents.length === 0 && <span className="text-xs text-ink-4">没有子代理：主代理自己干完全部的活。</span>}
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-[11.5px] text-ink-4">
        <Legend color={ld("#1d1d1f", "#e5e5ea")} text="task 派活" />
        <Legend color="#007aff" dashed text="send_message 回报 / 回合结束通知" />
        {teams.length > 0 && <Legend color="#af52de" dashed text="组员直接互发（交给枢纽）" />}
        {shared.some((s) => s.owner) && <Legend color="#8e8e93" dotted text="写共享状态" />}
        <span>点一个代理，看它第一次采样收到的完整上下文</span>
      </div>
    </div>
  );
}

function RoleNode({
  agent,
  hub,
  compact = false,
  selected,
  onSelect,
  nodeRef,
}: {
  agent: SubagentDraft;
  hub: boolean;
  /** 人多的组：只留名字和徽标，职责说明放到悬停提示里，一行排得下。 */
  compact?: boolean;
  selected: boolean;
  onSelect: (role: string) => void;
  nodeRef: (el: HTMLElement | null) => void;
}) {
  return (
    <button
      ref={nodeRef}
      type="button"
      onClick={() => onSelect(agent.id)}
      title={agent.description || undefined}
      className={`motion-colors flex ${compact ? "w-[86px]" : "w-[118px]"} shrink-0 flex-col items-start gap-1 rounded-xl border bg-white px-3 py-2 text-left shadow-sm ${
        selected ? "border-accent ring-4 ring-accent/15" : hub ? "border-[#af52de]" : "border-line-strong hover:border-accent"
      }`}
    >
      <span className="flex w-full items-center gap-1">
        <span className="truncate text-[13.5px] font-semibold text-ink">{agent.id}</span>
        {hub && <Crown size={12} className="shrink-0 text-[#af52de]" aria-label="枢纽" />}
      </span>
      {!compact && (
        <span className="line-clamp-2 min-h-[28px] text-[10.5px] leading-[14px] text-ink-4">{agent.description || agent.name || "（没有职责说明）"}</span>
      )}
      <span className="flex flex-wrap gap-1">
        {agent.keepAlive && (
          <Badge icon={Pin} tone="bg-[#fff7ed] text-[#c2410c]">
            常驻
          </Badge>
        )}
        {agent.readOnly && (
          <Badge icon={Eye} tone="bg-[#f0fdf4] text-[#15803d]">
            只读
          </Badge>
        )}
        <Badge icon={Wrench} tone="bg-[#f2f2f7] text-ink-3">
          {agent.tools === null ? "全部" : agent.tools.length}
        </Badge>
      </span>
    </button>
  );
}

function Badge({ icon: I, tone, children }: { icon: LucideIcon; tone: string; children: ReactNode }) {
  return (
    <span className={`flex items-center gap-0.5 rounded px-1.5 py-px text-[10px] font-medium ${tone}`}>
      <I size={9} />
      {children}
    </span>
  );
}

function Legend({ color, text, dashed, dotted }: { color: string; text: string; dashed?: boolean; dotted?: boolean }) {
  return (
    <span className="flex items-center gap-1.5">
      <svg width="22" height="6" aria-hidden>
        <line x1="0" y1="3" x2="22" y2="3" stroke={color} strokeWidth="1.6" strokeDasharray={dotted ? "2 3" : dashed ? "5 3" : undefined} />
      </svg>
      {text}
    </span>
  );
}

// ---- 第一次采样的完整上下文 ----

/**
 * 照真实的一轮拼出第一次采样的请求（`preset/preview`）：系统提示（按段）、工具表、
 * 第 0 步提醒 + 用户第一句话。`draft` 是当前草稿（含没保存的改动）。
 */
export function FirstSamplePreview({
  presetId,
  draft,
  role,
  onRole,
}: {
  presetId: string | null;
  draft: PresetDraft;
  role: string | null;
  onRole: (role: string | null) => void;
}) {
  const groups = useApp().groups;
  const projects = useMemo(() => {
    const seen = new Map<string, string>();
    for (const g of groups) for (const p of g.projects) if (p.path && !p.chat && !seen.has(p.path)) seen.set(p.path, p.name);
    return [...seen].map(([path, name]) => ({ path, name }));
  }, [groups]);
  const [cwd, setCwd] = useState<string>(() => projects[0]?.path ?? "");
  const [prompt, setPrompt] = useState("");
  const [data, setData] = useState<PresetPreview | null>(null);
  const [asked, setAsked] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const draftKey = JSON.stringify(draft);
  const latest = useRef(0);

  const run = useCallback(async () => {
    const ticket = ++latest.current;
    setLoading(true);
    setError(null);
    try {
      const r = await store.previewPreset({ id: presetId, draft, cwd: cwd || null, role, prompt });
      if (ticket !== latest.current) return;
      setData(r);
      setAsked(draftKey);
    } catch (e) {
      if (ticket === latest.current) setError(e instanceof Error ? e.message.replace(/^preset\/preview: /, "") : String(e));
    } finally {
      if (ticket === latest.current) setLoading(false);
    }
    // 草稿改了不自动重拼（每改一个字挂一次临时页太重）：标出「过期」，点一下重来。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [presetId, cwd, role, prompt, draftKey]);

  useEffect(() => {
    run();
    // 换项目 / 换代理时重拼。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cwd, role]);

  const stale = !!data && asked !== draftKey;
  const roles = draft.agents.map((a) => a.id).filter(Boolean);

  const copyAll = async () => {
    if (!data) return;
    const text = [
      `# system (${data.system.tokens} tokens)`,
      data.system.text,
      `# tools (${data.tools.length}, ${data.totals.tools} tokens)`,
      ...data.tools.map((t) => `## ${t.name}\n${t.description}\n${JSON.stringify(t.parameters)}`),
      `# messages (${data.totals.messages} tokens)`,
      ...data.messages.map((m) => `## ${m.kind}\n${m.text}`),
    ].join("\n\n");
    await navigator.clipboard.writeText(text).catch(() => {});
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        <select value={role ?? ""} onChange={(e) => onRole(e.target.value || null)} className={`${input} h-8 !w-[170px] shrink-0`} aria-label="看谁的第一次采样">
          <option value="">主代理</option>
          {roles.map((r) => (
            <option key={r} value={r}>
              子代理 {r}
            </option>
          ))}
        </select>
        <select value={cwd} onChange={(e) => setCwd(e.target.value)} className={`${input} h-8 !w-[220px] shrink-0`} aria-label="在哪个项目里">
          <option value="">日常聊天（不选项目）</option>
          {projects.map((p) => (
            <option key={p.path} value={p.path} title={p.path}>
              {p.name}
            </option>
          ))}
        </select>
        <input
          value={prompt}
          onChange={(e) => setPrompt(e.target.value)}
          onKeyDown={(e) => e.key === "Enter" && run()}
          placeholder={role ? "派给它的任务（不填用占位）" : "用户第一句话（不填用占位）"}
          className={`${input} h-8 !w-auto min-w-[200px] flex-1`}
        />
        <button
          type="button"
          onClick={run}
          disabled={loading}
          className="motion-colors flex h-8 items-center gap-1.5 rounded-lg bg-ink px-3 text-[12.5px] font-medium text-white shadow hover:bg-ink-2 disabled:opacity-60"
        >
          {loading ? <LoaderCircle size={13} className="animate-spin" /> : <RefreshCw size={13} />}
          {data ? "重新生成" : "生成"}
        </button>
        {data && (
          <button
            type="button"
            onClick={copyAll}
            className="motion-colors flex h-8 items-center gap-1.5 rounded-lg border border-line-strong bg-white px-3 text-[12.5px] font-medium text-ink-2 hover:bg-hover"
          >
            <Copy size={13} /> {copied ? "已复制" : "复制整份"}
          </button>
        )}
      </div>
      {stale && (
        <span className="enter-fade flex items-center gap-1.5 text-xs text-[#b45309]">
          <CircleAlert size={13} /> 草稿改过了，下面还是改之前的样子——点「重新生成」。
        </span>
      )}
      {error && (
        <span className="enter-fade flex items-center gap-1.5 rounded-lg border border-[#ffd0cc] bg-[#fff5f5] px-3 py-2 text-xs text-[#b3261e]">
          <CircleAlert size={13} /> 拼不出来：{error}
        </span>
      )}
      {data && (
        <div className={`flex flex-col gap-3 transition-opacity ${loading ? "opacity-60" : ""}`}>
          <Totals data={data} />
          <Fold
            icon={FileText}
            title="系统提示"
            meta={`${data.system.parts.length} 段 · ${data.system.tokens} tokens`}
            defaultOpen
          >
            <div className="flex flex-col gap-2">
              {data.system.parts.map((p, i) => (
                <Fold key={i} title={promptPartLabel(p.id)} meta={`${p.tokens} tokens`} small defaultOpen={p.id !== "base"}>
                  <Pre text={p.text} />
                </Fold>
              ))}
            </div>
          </Fold>
          <Fold icon={Wrench} title="工具表" meta={`${data.tools.length} 个 · ${data.totals.tools} tokens`}>
            <div className="flex flex-col gap-1.5">
              {data.tools.map((t) => (
                <Fold key={t.name} title={t.name} meta={`${t.tokens} tokens`} small mono>
                  <Pre text={`${t.description}\n\n${JSON.stringify(t.parameters, null, 2)}`} />
                </Fold>
              ))}
            </div>
          </Fold>
          <Fold icon={MessageSquare} title="消息" meta={`${data.messages.length} 条 · ${data.totals.messages} tokens`} defaultOpen>
            <div className="flex flex-col gap-1.5">
              {data.messages.map((m, i) =>
                m.kind === "user" ? (
                  <div key={i} className="flex flex-col gap-1 rounded-lg border border-accent/30 bg-accent/[0.05] px-3 py-2">
                    <span className="text-[11px] font-semibold text-accent">{role ? "派给它的任务" : "用户第一句话"} · {m.tokens} tokens</span>
                    <Pre text={m.text} plain />
                  </div>
                ) : (
                  <Fold key={i} title={reminderTitle(m.text)} meta={`提醒 · ${m.tokens} tokens`} small>
                    <Pre text={m.text} />
                  </Fold>
                ),
              )}
            </div>
          </Fold>
          <div className="flex flex-col gap-0.5 text-[11.5px] text-ink-4">
            <span>
              模型 {data.model || "（未设置）"} · 目录 <span className="font-mono">{data.cwd}</span> · tokens 为估算（同 /context）
            </span>
            {data.notes.map((n, i) => (
              <span key={i}>· {n}</span>
            ))}
          </div>
        </div>
      )}
      {!data && loading && (
        <span className="flex items-center gap-2 text-[12.5px] text-ink-4">
          <LoaderCircle size={14} className="animate-spin" /> 正在照真实的一轮拼请求…
        </span>
      )}
    </div>
  );
}

function Totals({ data }: { data: PresetPreview }) {
  const all = Math.max(data.totals.all, 1);
  const rows = [
    { label: "系统提示", value: data.totals.system, color: "bg-[#1d1d1f]" },
    { label: "工具表", value: data.totals.tools, color: "bg-[#007aff]" },
    { label: "消息", value: data.totals.messages, color: "bg-[#af52de]" },
  ];
  return (
    <div className="flex flex-col gap-1.5">
      <div className="flex h-2.5 overflow-hidden rounded-full bg-[#f2f2f7]">
        {rows.map((r) => (
          <span key={r.label} className={`${r.color} transition-[width] duration-500`} style={{ width: `${(r.value / all) * 100}%` }} />
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-x-4 text-[11.5px] text-ink-3">
        <span className="font-semibold text-ink">共约 {data.totals.all.toLocaleString()} tokens</span>
        {rows.map((r) => (
          <span key={r.label} className="flex items-center gap-1.5">
            <span className={`size-2 rounded-full ${r.color}`} />
            {r.label} {r.value.toLocaleString()}
          </span>
        ))}
      </div>
    </div>
  );
}

function Fold({
  icon: I,
  title,
  meta,
  children,
  defaultOpen = false,
  small = false,
  mono = false,
}: {
  icon?: LucideIcon;
  title: string;
  meta: string;
  children: ReactNode;
  defaultOpen?: boolean;
  small?: boolean;
  mono?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  return (
    <div className={`flex flex-col rounded-lg border ${small ? "border-line-soft bg-[#fbfbfd]" : "border-line-strong bg-white shadow-sm"}`}>
      <button type="button" onClick={() => setOpen((o) => !o)} className={`flex items-center gap-2 text-left ${small ? "px-2.5 py-1.5" : "px-3.5 py-2.5"}`}>
        <ChevronRight size={13} className={`shrink-0 text-ink-4 transition-transform duration-[var(--dur-base)] ${open ? "rotate-90" : ""}`} />
        {I && <I size={14} className="shrink-0 text-ink-3" />}
        <span className={`truncate ${small ? "text-[12px]" : "text-[13px] font-semibold"} text-ink ${mono ? "font-mono" : ""}`}>{title}</span>
        <span className="ml-auto shrink-0 text-[11px] text-ink-4">{meta}</span>
      </button>
      {open && <div className={`enter-fade ${small ? "px-2.5 pb-2" : "px-3.5 pb-3"}`}>{children}</div>}
    </div>
  );
}

function Pre({ text, plain = false }: { text: string; plain?: boolean }) {
  return (
    <pre
      className={`thin-scroll max-h-[420px] select-text overflow-auto whitespace-pre-wrap break-words font-mono text-[11.5px] leading-[17px] text-ink-2 ${
        plain ? "" : "rounded-md border border-line-soft bg-white p-2.5"
      }`}
    >
      {text}
    </pre>
  );
}
