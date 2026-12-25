// 浏览器与联网（cag）：内置浏览器的有头 / 无头 + [toolset.web_search] + [toolset.web_fetch]。
// 都是用到时现读：搜索和网页抓取下一次调用就按新设置；已开的浏览器不重启，下次拉起才生效。

import { useState } from "react";
import { ArrowDown, ArrowUp, X } from "lucide-react";
import { browserStatus, secretDelete, secretList, secretSet } from "../../dock/settingsApi";
import { useConfigKeys } from "./configKeys";
import { sourceRows, sourcesValue, type SearchSource } from "./searchSources";
import { autosave, Banner, Card, EnvPill, ErrorLine, Loading, Page, Pill, Row, Section, TextInput, Toggle, dangerText, useLoad } from "./ui";
import { imeComposing } from "../../dock/ime";

const int = (v: string) => {
  const n = Number(v.trim());
  return v.trim() && Number.isFinite(n) && n >= 0 ? Math.round(n) : null;
};
const MB = 1024 * 1024;

const STATE: Record<string, { label: string; kind: "green" | "gray" | "red" | "orange" }> = {
  connected: { label: "已连接", kind: "green" },
  disabled: { label: "已停用", kind: "gray" },
  missing: { label: "未启用", kind: "gray" },
  not_mounted: { label: "未挂载", kind: "gray" },
  unreachable: { label: "未连上", kind: "red" },
};

export function BrowserPane() {
  const c = useConfigKeys();
  const status = useLoad(browserStatus);
  const [headedNote, setHeadedNote] = useState(false);
  const [domainDraft, setDomainDraft] = useState("");
  if (c.loading) return <Loading />;

  const st = status.data ? STATE[status.data.state] : null;
  const headedEnv = status.data?.headedEnv ?? !!c.data?.env.DOCK_BROWSER_HEADED;
  const headed = c.get<boolean>("browser.headed") ?? false;
  const domains = c.get<string[]>("toolset.web_fetch.allowed_domains");
  const denyAll = Array.isArray(domains) && domains.length === 0;
  const maxBytes = c.get<number>("toolset.web_fetch.max_content_length");

  const addDomain = () => {
    const d = domainDraft.trim().replace(/^https?:\/\//, "").replace(/\/.*$/, "");
    setDomainDraft("");
    if (!d || (domains ?? []).includes(d)) return;
    void c.write("toolset.web_fetch.allowed_domains", [...(domains ?? []), d]);
  };

  return (
    <Page
      title="浏览器与联网"
      subtitle="内置浏览器、网页搜索和网页抓取"
      banner={
        headedNote && (
          <Banner kind="info" action={<button type="button" onClick={() => setHeadedNote(false)} className="text-[12px] text-[#0040dd]">知道了</button>}>
            已开的浏览器不重启：所有会话关掉浏览器后，下次拉起时生效
          </Banner>
        )
      }
    >
      {c.error && <ErrorLine>读不到配置：{c.error}</ErrorLine>}
      <Section title="内置浏览器">
        <Card>
          <Row label="状态" desc={status.data?.detail || undefined}>
            {st && <Pill kind={st.kind}>{st.label}</Pill>}
          </Row>
          <Row
            label="显示浏览器窗口（有头）"
            desc={headedEnv ? "DOCK_BROWSER_HEADED 已设：总是有头" : "关 = 无头（看不到窗口，桌面面板里照样能看画面）"}
          >
            {headedEnv && <EnvPill name="DOCK_BROWSER_HEADED" />}
            <Toggle
              on={headed || headedEnv}
              disabled={headedEnv}
              onChange={async (v) => {
                if (await c.write("browser.headed", v)) setHeadedNote(true);
              }}
            />
          </Row>
        </Card>
      </Section>

      <SearchSection configured={c.get<string[]>("toolset.web_search.sources")} write={(v) => void c.write("toolset.web_search.sources", v)} />

      <Section title="网页抓取 web_fetch">
        <Card>
          <Row label="超时" desc="整个请求的上限；连接恒 10 秒">
            <TextInput
              value={c.get<number>("toolset.web_fetch.timeout_secs")?.toString() ?? ""}
              onCommit={(v) => void c.write("toolset.web_fetch.timeout_secs", int(v))}
              placeholder="60"
              suffix="秒"
              width={110}
            />
          </Row>
          <Row label="响应体上限" desc="下完才判，超了这次抓取失败">
            <TextInput
              value={maxBytes ? String(+(maxBytes / MB).toFixed(2)) : ""}
              onCommit={(v) => {
                const n = Number(v.trim());
                void c.write("toolset.web_fetch.max_content_length", v.trim() && n > 0 ? Math.round(n * MB) : null);
              }}
              placeholder="10"
              suffix="MB"
              width={110}
            />
          </Row>
          <Row label="一次给模型多少正文" desc="长网页先给开头，全文存成文件，模型按需接着读">
            <TextInput
              value={c.get<number>("toolset.web_fetch.max_markdown_length")?.toString() ?? ""}
              onCommit={(v) => void c.write("toolset.web_fetch.max_markdown_length", int(v))}
              placeholder="30000"
              suffix="字节"
              width={130}
            />
          </Row>
          <Row label="只允许这些域名" desc="留空 = 不限制；要全部拒绝用下面的开关" top disabled={denyAll}>
            <div className="flex w-[300px] flex-wrap items-center justify-end gap-1.5">
              {(domains ?? []).map((d) => (
                <span key={d} className="flex items-center gap-1 rounded-full bg-[#f2f2f7] py-0.5 pl-2 pr-1 text-[11.5px] text-ink-2">
                  {d}
                  <button
                    type="button"
                    aria-label={`移除 ${d}`}
                    onClick={() => {
                      const next = (domains ?? []).filter((x) => x !== d);
                      void c.write("toolset.web_fetch.allowed_domains", next.length ? next : null);
                    }}
                    className="rounded-full p-0.5 text-ink-4 hover:bg-hover hover:text-ink"
                  >
                    <X size={10} />
                  </button>
                </span>
              ))}
              <input
                value={domainDraft}
                disabled={denyAll}
                onChange={(e) => setDomainDraft(e.target.value)}
                onKeyDown={(e) => {
                  if ((e.key === "Enter" || e.key === ",") && !imeComposing(e)) {
                    e.preventDefault();
                    addDomain();
                  }
                }}
                onBlur={addDomain}
                placeholder="加一个域名，回车"
                className="h-7 w-[140px] rounded-lg border border-line-strong bg-white px-2 text-[12px] outline-none focus:border-accent"
              />
            </div>
          </Row>
          <Row label="全部拒绝" desc="开了 web_fetch 一个网页都取不了（web_search 不受影响）">
            <Toggle
              on={denyAll}
              onChange={(v) => void c.write("toolset.web_fetch.allowed_domains", v ? [] : null)}
            />
          </Row>
          <Row
            label="转发代理"
            desc={<span className="text-[#c93400]">搜索也走它。设了之后代理成为信任边界：它会替你去连内网</span>}
          >
            <TextInput
              value={c.get<string>("toolset.web_fetch.proxy_endpoint") ?? ""}
              onCommit={(v) => void c.write("toolset.web_fetch.proxy_endpoint", v.trim() || null)}
              placeholder="http://127.0.0.1:7890"
              mono
              width={220}
            />
          </Row>
          <Row label="允许访问 localhost" desc="只放行 localhost / 127.0.0.0/8 / ::1；私有网段和云元数据地址永不放行">
            <Toggle
              on={c.get<boolean>("toolset.web_fetch.allow_local") ?? false}
              onChange={(v) => void c.write("toolset.web_fetch.allow_local", v ? true : null)}
            />
          </Row>
        </Card>
      </Section>
    </Page>
  );
}

const SOURCE_TEXT: Record<SearchSource, { label: string; desc: string }> = {
  kimi: { label: "Kimi", desc: "模型里配了 Kimi 套餐（kimi.com / kimi.ai 的 coding 地址）就能用，用它的密钥" },
  minimax: { label: "MiniMax", desc: "模型里配了 MiniMax 套餐就能用，用它的密钥" },
  exa: { label: "Exa", desc: "不填密钥也能用，额度是大家共用的，搜得密时会慢一点" },
  grok: { label: "Grok", desc: "在「订阅账号」登录了 Grok 就能用；一次十来秒，花订阅额度" },
};
/** Exa 密钥在 secrets.json 里的名字，和 dock-web 的 `EXA_KEY_NAME` 一致。 */
const EXA_KEY = "EXA_API_KEY";

function SearchSection({ configured, write }: { configured: string[] | null; write: (v: SearchSource[] | null) => void }) {
  const rows = sourceRows(configured);
  const on = rows.filter((r) => r.on).map((r) => r.id);
  const secrets = useLoad(secretList);
  const hasKey = secrets.data?.names.includes(EXA_KEY) ?? false;
  // 存好一次就换一个空的输入框：密钥不留在界面上。
  const [saved, setSaved] = useState(0);
  const save = async (change: () => ReturnType<typeof secretSet>) => {
    const r = await autosave(change);
    if (!r) return;
    secrets.set(r);
    setSaved((n) => n + 1);
  };
  const move = (i: number, by: -1 | 1) => {
    const next = [...on];
    [next[i], next[i + by]] = [next[i + by], next[i]];
    write(sourcesValue(next));
  };
  return (
    <Section title="网页搜索 web_search">
      <Card>
        {rows.map(({ id, on: enabled }, i) => (
          <Row key={id} label={SOURCE_TEXT[id].label} desc={SOURCE_TEXT[id].desc}>
            {enabled && on.length > 1 && (
              <span className="flex items-center">
                <MoveButton label={`${SOURCE_TEXT[id].label} 往前`} disabled={i === 0} onClick={() => move(i, -1)} up />
                <MoveButton label={`${SOURCE_TEXT[id].label} 往后`} disabled={i === on.length - 1} onClick={() => move(i, 1)} />
              </span>
            )}
            <Toggle
              label={`用 ${SOURCE_TEXT[id].label} 搜索`}
              on={enabled}
              onChange={(v) => write(sourcesValue(v ? [...on, id] : on.filter((x) => x !== id)))}
            />
          </Row>
        ))}
        <Row label="Exa 密钥" desc="可选。填了用你自己的额度；和其他密钥存在一起">
          {hasKey && (
            <>
              <Pill kind="green">已保存</Pill>
              <button type="button" onClick={() => void save(() => secretDelete(EXA_KEY))} className={dangerText}>
                删除
              </button>
            </>
          )}
          <TextInput
            key={saved}
            value=""
            type="password"
            mono
            width={200}
            placeholder={hasKey ? "填新的会换掉它" : "没填"}
            onCommit={(v) => {
              const key = v.trim();
              if (key) void save(() => secretSet(EXA_KEY, key));
            }}
          />
        </Row>
      </Card>
      <span className="text-xs text-ink-4">从上往下试，一个限流或出错就换下一个。搜索词会发给实际用到的那一家。登录了 Grok，agent 还能用 x_search 搜 X 上的帖子。</span>
    </Section>
  );
}

function MoveButton({ label, up, disabled, onClick }: { label: string; up?: boolean; disabled: boolean; onClick: () => void }) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
      className="motion-colors rounded-md p-1 text-ink-4 hover:bg-hover hover:text-ink disabled:opacity-30"
    >
      {up ? <ArrowUp size={13} /> : <ArrowDown size={13} />}
    </button>
  );
}
