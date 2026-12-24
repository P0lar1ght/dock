// 技能：按「个人 / 各项目 / Dock 自带」分组，一行一个，右边开关。个人的来自 ~/.dock/skills 和
// 各家 agent 共用的 ~/.agents/skills。
// 点一行打开详情：看 SKILL.md 全文、开关、卸载（移到废纸篓）、立即试用（开新对话填好 `/名字`）。

import { useEffect, useMemo, useState, type ReactNode } from "react";
import { ChevronRight, MoreHorizontal, Sparkles, X } from "lucide-react";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useApp } from "../../dock/store";
import { dock } from "../../dock/client";
import { skillDelete, skillEnable, skillList, type SkillRow } from "../../dock/settingsApi";
import { askApp } from "../../features/registry";
import { groupSkills, matchSkill, skillBody, skillTitle } from "../../skills";
import { Markdown } from "../Markdown";
import { Popover } from "../Popover";
import { Card, ErrorLine, Loading, Modal, Page, Pill, TextInput, Toggle, autosave, primaryButton, secondaryButton, useLoad } from "./ui";

const tilde = (p: string) => p.replace(/^\/Users\/[^/]+/, "~");
const baseName = (p: string) => p.replace(/\/+$/, "").split("/").pop() || p;
const dirOf = (s: SkillRow) => tilde(s.path.replace(/\/SKILL\.md$/, ""));
const ownerOf = (s: SkillRow) => (s.project ? baseName(s.project) : s.builtin ? "Dock 自带" : s.shared ? "个人（各工具共用）" : "个人");

export function SkillsPane() {
  const list = useLoad(skillList);
  const [query, setQuery] = useState("");
  const [openPath, setOpenPath] = useState<string | null>(null);
  // 刚拨的开关先显示成新的样子，等 Dock 回了整张表再换。
  const [flipping, setFlipping] = useState<ReadonlyMap<string, boolean>>(new Map());

  const skills = useMemo(
    () => (list.data ?? []).map((s) => (flipping.has(s.path) ? { ...s, enabled: flipping.get(s.path)! } : s)),
    [list.data, flipping],
  );
  const groups = groupSkills(skills.filter((s) => matchSkill(s, query)));
  const opened = skills.find((s) => s.path === openPath) ?? null;

  const flip = async (s: SkillRow, enabled: boolean) => {
    setFlipping((m) => new Map(m).set(s.path, enabled));
    const next = await autosave(() => skillEnable(s.path, enabled));
    if (next) list.set(next);
    setFlipping((m) => {
      const rest = new Map(m);
      rest.delete(s.path);
      return rest;
    });
  };

  return (
    <Page
      title="技能"
      subtitle="敲「/名字」就能用，agent 也会自己挑合适的来用。关掉的，两边都不再用。"
      actions={<TextInput value={query} onChange={setQuery} placeholder="搜索技能" width={200} />}
    >
      {list.loading && !list.data && <Loading />}
      {list.error && <ErrorLine>读不到技能：{list.error}</ErrorLine>}
      {list.data && (
        <>
          {!query.trim() && !groups.some((g) => g.kind === "user") && (
            <SkillGroup title="个人" count={0}>
              <div className="px-4 py-3 text-[12.5px] text-ink-4">
                还没有。放到 <span className="font-mono text-[11.5px]">~/.agents/skills/名字/SKILL.md</span>（Codex 等工具也认这里）或{" "}
                <span className="font-mono text-[11.5px]">~/.dock/skills/</span>，所有项目都能用。
              </div>
            </SkillGroup>
          )}
          {groups.map((g) => (
            <SkillGroup
              key={g.project ?? g.kind}
              title={g.kind === "user" ? "个人" : g.kind === "builtin" ? "Dock 自带" : baseName(g.project!)}
              where={g.project ? tilde(g.project) : undefined}
              count={g.rows.length}
            >
              {g.rows.map((s) => (
                <SkillLine key={s.path} skill={s} onOpen={() => setOpenPath(s.path)} onToggle={(on) => void flip(s, on)} />
              ))}
            </SkillGroup>
          ))}
          {groups.length === 0 && query.trim() && <span className="text-[12.5px] text-ink-4">没找到和「{query.trim()}」有关的技能。</span>}
        </>
      )}
      {opened && (
        <SkillDetail
          key={opened.path}
          skill={opened}
          onToggle={(on) => void flip(opened, on)}
          onRemoved={list.set}
          onClose={() => setOpenPath(null)}
        />
      )}
    </Page>
  );
}

/** 一组：标题可以收起。 */
function SkillGroup({ title, where, count, children }: { title: string; where?: string; count: number; children: ReactNode }) {
  const [open, setOpen] = useState(true);
  return (
    <section className="flex flex-col gap-2">
      <div className="flex items-baseline justify-between gap-3">
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="motion-colors flex shrink-0 items-center gap-1 text-[13px] font-medium text-ink-3 hover:text-ink"
        >
          {title}
          {count > 0 && <span className="text-[12px] font-normal text-ink-5">{count}</span>}
          <ChevronRight size={13} className={`text-ink-5 transition-transform duration-200 ${open ? "rotate-90" : ""}`} />
        </button>
        {where && <span className="truncate font-mono text-[11px] text-ink-5">{where}</span>}
      </div>
      {open && <Card>{children}</Card>}
    </section>
  );
}

function SkillTile({ on, size = 32 }: { on: boolean; size?: number }) {
  return (
    <span
      className={`motion-colors flex shrink-0 items-center justify-center rounded-full border border-line-soft ${on ? "bg-[#f2f2f7] text-ink-2" : "bg-white text-ink-5"}`}
      style={{ width: size, height: size }}
    >
      <Sparkles size={Math.round(size * 0.47)} strokeWidth={1.75} />
    </span>
  );
}

/** 一行说明这份技能现在的特殊之处；没有就不画。 */
function SkillState({ skill: s }: { skill: SkillRow }) {
  if (!s.enabled) return null;
  if (s.shadowed)
    return (
      <Pill kind="orange" title="还有一份同名的技能，用的是那一份">
        被同名技能盖住
      </Pill>
    );
  if (s.shadowedIn.length > 0)
    return (
      <Pill kind="orange" title={s.shadowedIn.map(tilde).join("\n")}>
        {s.shadowedIn.map(baseName).join("、")} 里用的是项目自己那份
      </Pill>
    );
  if (!s.userInvocable) return <Pill title="不能敲 / 调用，agent 需要时自己加载">只给 agent 用</Pill>;
  return null;
}

function SkillLine({ skill: s, onOpen, onToggle }: { skill: SkillRow; onOpen: () => void; onToggle: (on: boolean) => void }) {
  return (
    <div className="motion-colors flex items-center gap-3 border-b border-[#f0f0f3] pr-4 last:border-b-0 hover:bg-hover">
      <button type="button" onClick={onOpen} aria-label={`查看 ${s.name}`} className="flex min-w-0 flex-1 items-center gap-3 py-2.5 pl-4 text-left">
        <SkillTile on={s.enabled} />
        <span className={`flex min-w-0 flex-1 flex-col gap-0.5 ${s.enabled ? "" : "opacity-55"}`}>
          <span className="flex min-w-0 items-center gap-2">
            <span className="shrink-0 text-[13px] font-medium text-ink">{skillTitle(s.name)}</span>
            <span className="truncate font-mono text-[11px] text-ink-4">/{s.name}</span>
            <SkillState skill={s} />
          </span>
          <span className="truncate text-xs text-ink-4">{s.description}</span>
        </span>
      </button>
      <Toggle on={s.enabled} onChange={onToggle} label={`${s.enabled ? "关掉" : "打开"} ${s.name}`} />
    </div>
  );
}

const menuItem = "motion-colors flex h-8 w-full items-center rounded-md px-2.5 text-left text-[12.5px] hover:bg-hover";
const iconButton = "motion-colors flex size-7 items-center justify-center rounded-md text-ink-4 hover:bg-hover hover:text-ink";

function SkillDetail({
  skill: s,
  onToggle,
  onRemoved,
  onClose,
}: {
  skill: SkillRow;
  onToggle: (on: boolean) => void;
  onRemoved: (rows: SkillRow[]) => void;
  onClose: () => void;
}) {
  const remote = useApp().remote;
  const [body, setBody] = useState<{ text?: string; error?: string }>({});
  const [confirming, setConfirming] = useState(false);
  const [removing, setRemoving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    dock
      .call<{ text?: string }>("fs/read", { path: s.path })
      .then((f) => live && setBody({ text: skillBody(f.text ?? "") }))
      .catch((e) => live && setBody({ error: messageOf(e) }));
    return () => {
      live = false;
    };
  }, [s.path]);

  const remove = async () => {
    setRemoving(true);
    setError(null);
    try {
      const rows = await skillDelete(s.path);
      onClose();
      onRemoved(rows);
    } catch (e) {
      setError(messageOf(e));
      setRemoving(false);
      setConfirming(false);
    }
  };
  // 项目技能要在那个项目里才有。
  const tryIt = () => void askApp("dock:new-chat", { cwd: s.project, text: `/${s.name} ` });
  const trash = remote ? "那台机器的废纸篓" : "废纸篓";

  return (
    <Modal onClose={onClose} width={680}>
      <div className="flex items-start justify-between">
        <SkillTile on={s.enabled} size={44} />
        <div className="flex items-center gap-1.5">
          <Toggle on={s.enabled} onChange={onToggle} label={s.enabled ? "关掉这个技能" : "打开这个技能"} />
          <Popover
            title="更多"
            side="bottom"
            align="right"
            className={`ml-1.5 ${iconButton}`}
            panelClassName="min-w-[150px] px-1"
            trigger={<MoreHorizontal size={16} />}
          >
            {(close) => (
              <>
                {!remote && (
                  <button type="button" className={menuItem} onClick={() => (close(), void revealItemInDir(s.path).catch(() => {}))}>
                    在访达中显示
                  </button>
                )}
                <button type="button" className={menuItem} onClick={() => (close(), void navigator.clipboard.writeText(s.path))}>
                  复制路径
                </button>
              </>
            )}
          </Popover>
          <button type="button" aria-label="关闭" onClick={onClose} className={iconButton}>
            <X size={16} />
          </button>
        </div>
      </div>

      <div className="flex min-w-0 flex-col gap-1">
        <div className="flex min-w-0 items-center gap-2">
          <h2 className="truncate text-[18px] font-semibold tracking-[-0.2px] text-ink">{skillTitle(s.name)}</h2>
          <span className="shrink-0 text-[15px] text-ink-4">技能</span>
          <SkillState skill={s} />
        </div>
        <p className="max-h-[7.5em] overflow-y-auto text-[13px] leading-[1.55] text-ink-2">{s.description}</p>
        <span className="mt-1 truncate font-mono text-[11px] text-ink-4" title={s.path}>
          {ownerOf(s)} · {dirOf(s)}
        </span>
      </div>

      <div className="h-[min(46vh,420px)] overflow-y-auto rounded-xl border border-line-soft px-5 py-4">
        {body.error ? (
          <ErrorLine>读不到正文：{body.error}</ErrorLine>
        ) : body.text === undefined ? (
          <Loading />
        ) : body.text ? (
          <Markdown text={body.text} size="view" />
        ) : (
          <span className="text-[12.5px] text-ink-4">正文是空的。</span>
        )}
      </div>

      {error && <ErrorLine>没卸载成：{error}</ErrorLine>}
      {confirming ? (
        <div className="enter-fade flex items-center justify-between gap-3">
          <span className="min-w-0 text-[12.5px] leading-[1.5] text-ink-2">
            把 <span className="break-all font-mono text-[11.5px]">{dirOf(s)}</span> 整个移到{trash}？
            {s.project && "它是项目里的文件，用 git 管着的话会显示成删除。"}
            {s.shared && "Codex 等别的工具也在用这个目录，那边也会没有；只是 Dock 不想用的话，关掉就行。"}
          </span>
          <div className="flex shrink-0 gap-2">
            <button type="button" className={secondaryButton} disabled={removing} onClick={() => setConfirming(false)}>
              取消
            </button>
            <button
              type="button"
              disabled={removing}
              onClick={() => void remove()}
              className="motion-colors flex h-8 items-center rounded-lg bg-[#ff3b30] px-3 text-[12.5px] font-medium text-white shadow-sm hover:bg-[#e0352b] disabled:opacity-50"
            >
              {removing ? "正在移…" : `移到${trash}`}
            </button>
          </div>
        </div>
      ) : (
        <div className="flex items-center justify-between gap-3">
          {s.builtin ? (
            <span className="text-xs text-ink-4">Dock 自带的，跟着 Dock 一起更新，只能关掉。</span>
          ) : (
            <button
              type="button"
              onClick={() => setConfirming(true)}
              className="motion-colors flex h-8 items-center rounded-lg bg-[#ff3b3014] px-3 text-[12.5px] font-medium text-[#ff3b30] hover:bg-[#ff3b301a]"
            >
              卸载
            </button>
          )}
          {s.userInvocable && (
            <button
              type="button"
              disabled={!s.enabled || s.shadowed}
              title={!s.enabled ? "先打开这个技能" : s.shadowed ? "被同名技能盖住了" : `开一个新对话，输入框里填好 /${s.name}`}
              onClick={tryIt}
              className={primaryButton}
            >
              立即试用
            </button>
          )}
        </div>
      )}
    </Modal>
  );
}

const messageOf = (e: unknown) => (e instanceof Error ? e.message.replace(/^[\w/]+: /, "") : String(e));
