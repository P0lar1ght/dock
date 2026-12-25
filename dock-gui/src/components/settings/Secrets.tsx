// 密钥：$DOCK_HOME/secrets.json 里的全部名字（值只进不出）。模型供应商的 API Key、插件用
// `host.secret` 读的都在这一处，所以每一条写明谁在用，删之前说清后果。

import { useState } from "react";
import { Plus } from "lucide-react";
import { errorText, modelListing, providerList, secretDelete, secretList, secretSet } from "../../dock/settingsApi";
import { Card, ErrorLine, Loading, Modal, Page, Section, TextInput, autosave, primaryButton, secondaryButton, smallButton, useLoad } from "./ui";

/** 密钥名 → 用它的供应商 / 单独配的模型。读不到就当没有，列表照样能看。 */
async function modelUsers(): Promise<Map<string, string[]>> {
  const [providers, models] = await Promise.all([
    providerList().then((r) => r.providers, () => []),
    modelListing().then((r) => r.models, () => []),
  ]);
  const users = new Map<string, string[]>();
  const add = (key: string | null | undefined, who: string) => {
    if (!key) return;
    const list = users.get(key) ?? [];
    if (!list.includes(who)) users.set(key, [...list, who]);
  };
  for (const p of providers) add(p.envKey, p.name || p.id);
  // 挂在供应商下面的模型跟着供应商走，不重复列。
  for (const m of models) if (!m.provider) add(m.keyEnv, m.label || m.id);
  return users;
}

export function SecretsPane() {
  const list = useLoad(secretList);
  const users = useLoad(modelUsers).data ?? new Map<string, string[]>();
  const [adding, setAdding] = useState(false);
  const names = list.data?.names ?? [];
  const forModels = names.filter((n) => users.has(n));
  const others = names.filter((n) => !users.has(n));
  const remove = async (name: string) => {
    const r = await autosave(() => secretDelete(name));
    if (r) list.set(r);
  };
  return (
    <Page
      title="密钥"
      subtitle="模型和插件用的密钥都存在这里。填进去就不再显示，要换就用同一个名字再存一次。"
      actions={
        <button type="button" onClick={() => setAdding(true)} className={primaryButton}>
          <Plus size={13} />
          添加密钥
        </button>
      }
    >
      {list.loading && !list.data && <Loading />}
      {list.error && <ErrorLine>读不到密钥：{list.error}</ErrorLine>}
      {list.data && names.length === 0 && (
        <Card>
          <div className="px-4 py-3 text-[12.5px] text-ink-4">还没有。在「模型与密钥」里填的 API Key、插件要的密钥，存好后都会列在这里。</div>
        </Card>
      )}
      {forModels.length > 0 && (
        <Section title="模型在用">
          <Card>
            {forModels.map((n) => (
              <SecretRow key={n} name={n} users={users.get(n)!} onDelete={() => remove(n)} />
            ))}
          </Card>
        </Section>
      )}
      {others.length > 0 && (
        <Section title="插件和其他">
          <Card>
            {others.map((n) => (
              <SecretRow key={n} name={n} users={[]} onDelete={() => remove(n)} />
            ))}
          </Card>
        </Section>
      )}
      {list.data && (
        <div className="flex flex-col gap-1 text-[12px] leading-relaxed text-ink-4">
          <span>
            存在 <span className="font-mono">{list.data.path.replace(/^\/Users\/[^/]+/, "~")}</span>，只有你这个系统用户能读，内容没有加密。
          </span>
          <span>
            也可以不存在这里，用环境变量：模型的用同名变量，插件的用 <span className="font-mono">DOCK_SECRET_&lt;名字&gt;</span>（名字转大写，非字母数字换成 _）。
          </span>
        </div>
      )}
      {adding && (
        <AddSecret
          names={names}
          onClose={() => setAdding(false)}
          onSaved={(r) => {
            list.set(r);
            setAdding(false);
          }}
        />
      )}
    </Page>
  );
}

function SecretRow({ name, users, onDelete }: { name: string; users: string[]; onDelete: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const who = users.join("、");
  return (
    <div className="group flex items-center justify-between gap-3 border-b border-[#f0f0f3] px-4 py-3 last:border-b-0">
      <div className="flex min-w-0 flex-col gap-0.5">
        <span className="truncate font-mono text-[12.5px] text-ink">{name}</span>
        <span className={`truncate text-xs ${confirm && who ? "text-[#c0392b]" : "text-ink-4"}`}>{who ? (confirm ? `删掉后 ${who} 就连不上了` : `${who} 在用`) : name === "EXA_API_KEY" ? "网页搜索用的 Exa 密钥；删掉后改用免 key 的额度" : "没有模型在用；插件可以按这个名字来取"}</span>
      </div>
      {confirm ? (
        <span className="enter-fade flex shrink-0 items-center gap-1.5">
          <button type="button" onClick={() => setConfirm(false)} className={smallButton}>
            取消
          </button>
          <button
            type="button"
            onClick={() => {
              setConfirm(false);
              onDelete();
            }}
            className="motion-colors flex h-7 items-center rounded-md bg-[#ff3b30] px-3 text-[11.5px] font-medium text-white"
          >
            删除
          </button>
        </span>
      ) : (
        <button type="button" onClick={() => setConfirm(true)} className="shrink-0 rounded-md px-2 py-1 text-[12px] font-medium text-[#ff3b30] hover:bg-[#ff3b3014]">
          删除
        </button>
      )}
    </div>
  );
}

function AddSecret({ names, onClose, onSaved }: { names: string[]; onClose: () => void; onSaved: (r: { names: string[]; path: string }) => void }) {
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
        {names.includes(name) && <span className="text-xs text-[#b25e00]">已经有这个名字，保存会换掉原来的值</span>}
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
