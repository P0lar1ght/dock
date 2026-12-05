// 技能与密钥。插件的启停、源码和设置卡在侧栏「插件」整页（components/plugins）。
// - 技能：每一层发现的技能，被更高层同名遮住的标出来；只读。
// - 密钥：插件用 host.secret 读的 $DOCK_HOME/secrets.json（只列名字，值只进不出）。

import { useState } from "react";
import { FolderOpen, Plus } from "lucide-react";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useApp } from "../../dock/store";
import { errorText, secretDelete, secretList, secretSet, skillList, type SkillRow } from "../../dock/settingsApi";
import { Card, ErrorLine, Loading, Modal, Page, Pill, Section, Tabs, TextInput, autosave, primaryButton, secondaryButton, smallButton, useLoad } from "./ui";

export function PluginsPane() {
  const [tab, setTab] = useState<"skills" | "secrets">("skills");
  return (
    <Page title="技能与密钥" subtitle="斜杠技能与插件密钥。插件的启停和源码在侧栏「插件」。">
      <div className="flex items-center justify-between gap-3">
        <Tabs
          value={tab}
          onChange={setTab}
          tabs={[
            { value: "skills", label: "技能" },
            { value: "secrets", label: "密钥" },
          ]}
        />
        <button type="button" onClick={() => window.dispatchEvent(new CustomEvent("dock:open-plugins"))} className="shrink-0 text-[12px] text-accent hover:underline">
          打开插件页 →
        </button>
      </div>
      <div key={tab} className="enter-fade flex flex-col gap-5">
        {tab === "skills" ? <SkillsTab /> : <SecretsTab />}
      </div>
    </Page>
  );
}

const rowClass = "group flex items-center justify-between gap-3 border-b border-[#f0f0f3] px-4 py-3 last:border-b-0";
const tilde = (p: string) => p.replace(/^\/Users\/[^/]+/, "~");
const baseName = (p: string) => p.replace(/\/+$/, "").split("/").pop() || p;

function SkillsTab() {
  const list = useLoad(skillList);
  if (list.loading && !list.data) return <Loading />;
  if (list.error) return <ErrorLine>读不到技能：{list.error}</ErrorLine>;
  const skills = list.data ?? [];
  const global = skills.filter((s) => !s.project);
  const byProject = new Map<string, SkillRow[]>();
  for (const s of skills.filter((x) => x.project)) byProject.set(s.project!, [...(byProject.get(s.project!) ?? []), s]);
  return (
    <>
      <Section title="内置与用户级" right={<span className="text-[11.5px] text-ink-4">所有项目都看得到</span>}>
        <SkillCard rows={global} empty="还没有。放一个 SKILL.md 到 ~/.dock/skills/<名字>/。" />
      </Section>
      {[...byProject].map(([project, rows]) => (
        <Section key={project} title={`项目 · ${baseName(project)}`} right={<span className="font-mono text-[11px] text-ink-4">{tilde(project)}</span>}>
          <SkillCard rows={rows} />
        </Section>
      ))}
      {byProject.size === 0 && (
        <span className="text-[12px] text-ink-4">打开过的项目里都没有项目技能（skills/、.agents/skills/、.dock/skills/）。</span>
      )}
    </>
  );
}

function SkillCard({ rows, empty }: { rows: SkillRow[]; empty?: string }) {
  const remote = useApp().remote;
  return (
    <Card>
      {rows.length === 0 && <div className="px-4 py-3 text-[12.5px] text-ink-4">{empty}</div>}
      {rows.map((s) => {
        const hidden = s.shadowed;
        return (
          <div key={s.path} className={`${rowClass} ${hidden ? "bg-[#fff8ec]" : ""}`}>
            <div className="flex min-w-0 flex-col gap-0.5">
              <div className="flex flex-wrap items-center gap-2">
                <span className={`font-mono text-[12.5px] ${hidden ? "text-ink-4" : "text-ink"}`}>/{s.name}</span>
                {hidden && <Pill kind="orange">被同名技能遮住</Pill>}
                {!hidden && s.shadowedIn.length > 0 && (
                  <Pill kind="orange" title={s.shadowedIn.map(tilde).join("\n")}>
                    在 {s.shadowedIn.map(baseName).join("、")} 里被项目技能盖住
                  </Pill>
                )}
                {!s.userInvocable && <Pill title="只能由 agent 用 skill 工具加载">不可手动调用</Pill>}
              </div>
              {s.description && <span className="truncate text-xs text-ink-4">{s.description}</span>}
              <span className="truncate font-mono text-[11px] text-ink-5">{tilde(s.path)}</span>
            </div>
            <div className="flex shrink-0 items-center gap-2">
              <Pill>{s.scope}</Pill>
              {!remote && (
                <button
                  type="button"
                  aria-label="在访达中显示"
                  onClick={() => revealItemInDir(s.path).catch(() => {})}
                  className="rounded-md p-1.5 text-ink-4 opacity-0 hover:bg-hover hover:text-ink group-hover:opacity-100"
                >
                  <FolderOpen size={13} />
                </button>
              )}
            </div>
          </div>
        );
      })}
    </Card>
  );
}

function SecretsTab() {
  const list = useLoad(secretList);
  const [adding, setAdding] = useState(false);
  const [confirm, setConfirm] = useState<string | null>(null);
  if (list.loading && !list.data) return <Loading />;
  if (list.error) return <ErrorLine>读不到 secrets.json：{list.error}</ErrorLine>;
  const names = list.data?.names ?? [];
  return (
    <>
      <Section
        title={`密钥列表 · ${list.data?.path.replace(/^\/Users\/[^/]+/, "~") ?? ""}`}
        right={
          <button type="button" onClick={() => setAdding(true)} className={primaryButton}>
            <Plus size={13} />
            添加密钥
          </button>
        }
      >
        <Card>
          {names.length === 0 && <div className="px-4 py-3 text-[12.5px] text-ink-4">还没有。插件里 host.secret("名字") 读的就是这里。</div>}
          {names.map((n) => (
            <div key={n} className={rowClass}>
              <div className="flex flex-col gap-0.5">
                <span className="font-mono text-[12.5px] text-ink">{n}</span>
                <span className="font-mono text-xs tracking-widest text-ink-4">••••••••••••</span>
              </div>
              {confirm === n ? (
                <span className="enter-fade flex items-center gap-1.5">
                  <button type="button" onClick={() => setConfirm(null)} className={smallButton}>
                    取消
                  </button>
                  <button
                    type="button"
                    onClick={async () => {
                      setConfirm(null);
                      const r = await autosave(() => secretDelete(n));
                      if (r) list.set(r);
                    }}
                    className="motion-colors flex h-7 items-center rounded-md bg-[#ff3b30] px-3 text-[11.5px] font-medium text-white"
                  >
                    删除
                  </button>
                </span>
              ) : (
                <button type="button" onClick={() => setConfirm(n)} className="rounded-md px-2 py-1 text-[12px] font-medium text-[#ff3b30] hover:bg-[#ff3b3014]">
                  删除
                </button>
              )}
            </div>
          ))}
        </Card>
      </Section>
      <span className="text-[12px] text-ink-4">也可以用环境变量 DOCK_SECRET_&lt;名字&gt;（名字转大写，非字母数字换成 _）</span>
      {adding && (
        <AddSecret
          onClose={() => setAdding(false)}
          onSaved={(r) => {
            list.set(r);
            setAdding(false);
          }}
        />
      )}
    </>
  );
}

function AddSecret({ onClose, onSaved }: { onClose: () => void; onSaved: (r: { names: string[]; path: string }) => void }) {
  const [name, setName] = useState("");
  const [value, setValue] = useState("");
  const [error, setError] = useState<string | null>(null);
  const valid = /^[A-Za-z][A-Za-z0-9_-]{0,63}$/.test(name);
  return (
    <Modal onClose={onClose}>
      <span className="text-base font-semibold text-ink">添加密钥</span>
      <div className="flex flex-col gap-2">
        <TextInput value={name} onChange={setName} placeholder="名字，如 github" mono width="100%" autoFocus invalid={!!name && !valid} />
        <TextInput value={value} onChange={setValue} placeholder="值" type="password" mono width="100%" />
        {name && !valid && <span className="text-xs text-[#ff3b30]">字母开头，只能用字母、数字、- 和 _</span>}
        {error && <span className="text-xs text-[#ff3b30]">{error}</span>}
      </div>
      <div className="flex justify-end gap-2">
        <button type="button" onClick={onClose} className={secondaryButton}>
          取消
        </button>
        <button
          type="button"
          disabled={!valid || !value}
          onClick={async () => {
            try {
              onSaved(await secretSet(name, value));
            } catch (e) {
              setError(errorText(e));
            }
          }}
          className={primaryButton}
        >
          保存
        </button>
      </div>
    </Modal>
  );
}
