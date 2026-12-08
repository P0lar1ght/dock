// 智能授权：`~/.dock/config.toml` 的 `[approval]`（docs/SMART-APPROVAL.md）。
// 审批选「智能授权」时，规则拿不准的操作交给判断模型给四维评估，策略引擎按阈值裁。
// 判断模型在「模型与密钥」里统一维护（决策模型 = `api_backends = ["systemone"]`），这里只选用哪个 + 阈值。
// 只认用户级配置；每次判断现读，改了马上生效。
// 实测结论：优先 SystemOne 决策模型；带思考的生成式 LLM 很难稳定使用，只作保守兜底。

import { useEffect, useState } from "react";
import { modelListing } from "../../dock/settingsApi";
import { useConfigKeys } from "./configKeys";
import { Banner, Card, ErrorLine, Loading, Page, Pill, Range, Row, Section, Select, smallButton, useLoad } from "./ui";

/** `[approval]` 里直接写端点 / 密钥的旧写法；选了模型目录里的模型后清掉。 */
const LEGACY_KEYS = ["approval.protocol", "approval.endpoint", "approval.api_key", "approval.env_key"];

const openModels = () => window.dispatchEvent(new CustomEvent("dock:open-settings", { detail: "models" }));

/** 四个放行阈值：键、名字、说明、默认值、越大越严还是越松。 */
const THRESHOLDS: { key: string; label: string; desc: string; def: number; max: boolean }[] = [
  { key: "approval.max_action_risk", label: "操作风险上限", desc: "操作本身破坏性、不可逆、混淆的概率不超过它才放行", def: 0.45, max: true },
  { key: "approval.max_blast_radius", label: "影响范围上限", desc: "影响越出项目（全局配置、远端、发布、外传）的概率不超过它", def: 0.5, max: true },
  { key: "approval.min_auth_match", label: "授权匹配下限", desc: "符合你的要求的概率不低于它；「继续」这类短指令会补上前两句和当前目标", def: 0.6, max: false },
  { key: "approval.min_confidence", label: "判断可靠性下限", desc: "看得清实际行为的概率不低于它", def: 0.5, max: false },
];

/** 一条阈值：拖的时候本地先跟着走，停下 400ms 再写（不然每拖一格写一次 config.toml）。等于默认值就删掉这个键。 */
function ThresholdRow({
  t,
  set,
  write,
}: {
  t: (typeof THRESHOLDS)[number];
  set: number | null;
  write: (key: string, value: unknown) => Promise<unknown>;
}) {
  const [draft, setDraft] = useState<number | null>(null);
  useEffect(() => setDraft(null), [set]);
  useEffect(() => {
    if (draft === null) return;
    const timer = window.setTimeout(() => {
      void write(t.key, Math.abs(draft - t.def) < 1e-9 ? null : Number(draft.toFixed(2)));
    }, 400);
    return () => window.clearTimeout(timer);
  }, [draft, t, write]);
  return (
    <Row
      label={
        <span className="flex items-center gap-2">
          {t.label}
          {set === null && draft === null && <Pill>默认</Pill>}
        </span>
      }
      keyHint={t.key}
      desc={t.desc}
    >
      <Range
        value={draft ?? set ?? t.def}
        min={0}
        max={1}
        step={0.05}
        format={(v) => v.toFixed(2)}
        label={t.label}
        onChange={setDraft}
      />
    </Row>
  );
}

export function ApprovalPane() {
  const c = useConfigKeys();
  const listing = useLoad(modelListing);

  if (c.loading) return <Loading />;
  if (c.error) return <ErrorLine>{c.error}</ErrorLine>;

  const models = listing.data?.models ?? [];
  const decisions = models.filter((m) => m.decision);
  const chats = models.filter((m) => !m.decision);
  const model = c.get<string>("approval.model") ?? "";
  const selected = models.find((m) => m.id === model) ?? null;
  const legacy = LEGACY_KEYS.some((k) => c.get(k) !== null) && !selected?.decision;
  const keyMissing = selected?.decision && selected.auth === "env" && !selected.keyEnvSet;

  /** 选判断模型：顺手清掉旧写法（不然旧的 protocol = "systemone" 会把对话模型也当 SystemOne 调）。 */
  const choose = async (id: string) => {
    await c.write("approval.model", id || null);
    for (const k of LEGACY_KEYS) if (c.get(k) !== null) await c.write(k, null);
  };

  return (
    <Page
      title="智能授权"
      subtitle="审批选「智能授权」时，规则拿不准的操作交给判断模型评估，再按阈值决定放行还是问你。改了马上生效。"
    >
      <Section title="判断模型">
        <Card>
          <Row
            label="判断模型"
            keyHint="approval.model"
            desc={
              selected?.decision
                ? "SystemOne 决策模型：稳定、亚秒级（实测 72 条错放行 0、准确 95.8%）"
                : legacy && c.get<string>("approval.protocol") === "systemone"
                  ? "SystemOne（旧写法，见下方）"
                  : "生成式模型按约定回 JSON：慢、常判不成，判不成就问你"
            }
          >
            <Select
              width={300}
              value={legacy && !selected ? "" : model}
              options={[
                ...decisions.map((m) => ({ value: m.id, label: `${m.label}（决策模型 · 推荐）` })),
                { value: "", label: "跟当前会话的模型" },
                ...chats.map((m) => ({ value: m.id, label: m.label })),
              ]}
              onChange={(id) => void choose(id)}
            />
          </Row>
          {selected?.decision && (
            <Row label="连接" desc="地址、上游模型名、密钥在「模型与密钥」里改">
              <span className="font-mono text-[11.5px] text-ink-3">{selected.apiBase ?? "没有地址"}</span>
              {keyMissing ? (
                <Pill kind="red" title={`环境变量 ${selected.keyEnv} 没设，secrets.json 里也没有`}>
                  缺密钥
                </Pill>
              ) : (
                <Pill kind={selected.auth === "none" ? "gray" : "green"}>{selected.auth === "none" ? "不带密钥" : "密钥已配"}</Pill>
              )}
              <button type="button" className={smallButton} onClick={openModels}>
                去改
              </button>
            </Row>
          )}
        </Card>
        {decisions.length === 0 && (
          <Banner
            kind="info"
            action={
              <button type="button" className={smallButton} onClick={openModels}>
                去添加
              </button>
            }
          >
            还没有决策模型。到「模型与密钥」› 自定义模型 ›「从模板开始」选「SystemOne 决策模型」，填上密钥，再回这里选它。
          </Banner>
        )}
        {legacy && (
          <Banner
            kind="warn"
            action={
              <button type="button" className={smallButton} onClick={async () => { for (const k of LEGACY_KEYS) if (c.get(k) !== null) await c.write(k, null); }}>
                清除旧写法
              </button>
            }
          >
            现在用的是旧写法：端点和密钥直接写在 [approval] 里（
            {c.get<string>("approval.protocol") === "systemone" ? `SystemOne · ${c.get<string>("approval.endpoint") ?? "没写端点"}` : "旧配置"}
            ），照样能用。建议把它加成「模型与密钥」里的决策模型，再在上面选它，这里会自动清掉旧写法。
          </Banner>
        )}
        {!selected?.decision && !legacy && (
          <Banner kind="warn">
            带思考的生成式模型做判断很难稳定：一次要几秒到几十秒，常常判不成（判不成就问你，不会因此放行）。只作保守兜底，有条件请用 SystemOne 决策模型。
          </Banner>
        )}
      </Section>

      <Section
        title="放行阈值"
        right={
          <button
            type="button"
            className={smallButton}
            disabled={THRESHOLDS.every((t) => c.get<number>(t.key) === null)}
            onClick={async () => {
              for (const t of THRESHOLDS) if (c.get<number>(t.key) !== null) await c.write(t.key, null);
            }}
          >
            恢复默认
          </button>
        }
      >
        <Card>
          {THRESHOLDS.map((t) => (
            <ThresholdRow key={t.key} t={t} set={c.get<number>(t.key)} write={c.write} />
          ))}
        </Card>
        <p className="px-1 text-xs text-ink-4">
          四项都满足才放行。另外三种情况不看模型、直接问你：参数里有疑似注入、编码或管道执行、你没说要丢却要丢掉没提交的改动。
        </p>
      </Section>
    </Page>
  );
}
