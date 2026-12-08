// 智能授权：`~/.dock/config.toml` 的 `[approval]`（docs/SMART-APPROVAL.md）。
// 审批选「智能授权」时，规则拿不准的操作交给判断模型给四维评估，策略引擎按阈值裁。
// 只认用户级配置；每次判断现读，改了马上生效，不用重启。
// 实测结论：优先 SystemOne 决策模型；带思考的生成式 LLM 很难稳定使用，只作保守兜底。

import { useEffect, useState } from "react";
import { modelListing } from "../../dock/settingsApi";
import { useConfigKeys } from "./configKeys";
import {
  Banner,
  Card,
  ErrorLine,
  Loading,
  Page,
  Pill,
  Range,
  Row,
  Section,
  Segmented,
  Select,
  TextInput,
  secondaryButton,
  smallButton,
  useLoad,
} from "./ui";

type Protocol = "llm_json" | "systemone";
type KeyMode = "env" | "inline";

/** 推荐的 SystemOne 端点与模型（intern-ai discovery-api，实测见 SMART-APPROVAL 第 5 节）。 */
const SYSTEMONE_ENDPOINT = "https://discovery-api.intern-ai.org.cn/v1";
const SYSTEMONE_MODEL = "intern-decision-4b";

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
  const protocol = (c.get<string>("approval.protocol") ?? "llm_json") as Protocol;
  const model = c.get<string>("approval.model") ?? "";
  const hasKey = c.get<boolean>("approval.api_key") === true;
  const envKey = c.get<string>("approval.env_key") ?? "";
  const [keyMode, setKeyMode] = useState<KeyMode>("env");
  const [keyDraft, setKeyDraft] = useState("");
  // 文件里写了行内密钥就显示「直接填写」。
  useEffect(() => {
    if (hasKey) setKeyMode("inline");
  }, [hasKey]);

  if (c.loading) return <Loading />;
  if (c.error) return <ErrorLine>{c.error}</ErrorLine>;

  const models = listing.data?.models ?? [];
  const inCatalog = (id: string) => models.some((m) => m.id === id);

  /** 切协议：`model` 两边意思不同（SystemOne 的模型名 / 模型目录里的 id），顺手换成对的。 */
  const switchProtocol = async (next: Protocol) => {
    if (next === protocol) return;
    await c.write("approval.protocol", next === "llm_json" ? null : next);
    if (next === "systemone") {
      if (!model || inCatalog(model)) await c.write("approval.model", SYSTEMONE_MODEL);
      if (!c.get<string>("approval.endpoint")) await c.write("approval.endpoint", SYSTEMONE_ENDPOINT);
    } else if (model && !inCatalog(model)) {
      await c.write("approval.model", null);
    }
  };

  const systemOneMissing =
    protocol === "systemone" &&
    [!c.get<string>("approval.endpoint") && "端点", !model && "模型", !hasKey && !envKey && "密钥"].filter(Boolean);

  return (
    <Page
      title="智能授权"
      subtitle="审批选「智能授权」时，规则拿不准的操作交给判断模型评估，再按阈值决定放行还是问你。改了马上生效。"
    >
      <Section title="判断方式">
        <Card>
          <Row
            label="判断模型"
            keyHint="approval.protocol"
            desc={
              protocol === "systemone"
                ? "结构化决策模型：稳定、亚秒级（实测 72 条错放行 0、准确 95.8%）"
                : "生成式模型按约定回 JSON：慢、常判不成，判不成就问你"
            }
          >
            <Segmented
              value={protocol}
              options={[
                { value: "systemone", label: "SystemOne（推荐）" },
                { value: "llm_json", label: "生成式模型" },
              ]}
              onChange={(v) => void switchProtocol(v)}
            />
          </Row>

          {protocol === "systemone" ? (
            <>
              <Row label="端点" keyHint="approval.endpoint" desc="写到 /v1 就行，会补成 …/v1/systemone；本机 vLLM / MLX 也可以">
                <TextInput
                  value={c.get<string>("approval.endpoint") ?? ""}
                  onCommit={(v) => void c.write("approval.endpoint", v.trim() || null)}
                  placeholder={SYSTEMONE_ENDPOINT}
                  mono
                  width={300}
                />
              </Row>
              <Row label="模型" keyHint="approval.model">
                <TextInput
                  value={model}
                  onCommit={(v) => void c.write("approval.model", v.trim() || null)}
                  placeholder={SYSTEMONE_MODEL}
                  mono
                  width={300}
                />
              </Row>
              <Row label="密钥来源" desc="本机服务可以不填">
                <Segmented
                  value={keyMode}
                  options={[
                    { value: "env", label: "环境变量" },
                    { value: "inline", label: "直接填写" },
                  ]}
                  onChange={(v) => {
                    setKeyMode(v);
                    if (v === "env" && hasKey) void c.write("approval.api_key", null);
                    if (v === "inline" && envKey) void c.write("approval.env_key", null);
                  }}
                />
              </Row>
              {keyMode === "env" ? (
                <Row label="变量名" keyHint="approval.env_key" desc="先找同名环境变量，再找 ~/.dock/secrets.json 里同名的那项">
                  <TextInput
                    value={envKey}
                    onCommit={(v) => void c.write("approval.env_key", v.trim() || null)}
                    placeholder="SYSTEMONE_API_KEY"
                    mono
                    width={300}
                  />
                </Row>
              ) : (
                <Row
                  label="密钥"
                  keyHint="approval.api_key"
                  desc={<span className="text-[#c93400]">会以明文写进 config.toml，建议用环境变量</span>}
                >
                  <TextInput
                    value={keyDraft}
                    onChange={setKeyDraft}
                    type="password"
                    mono
                    width={220}
                    placeholder={hasKey ? "已保存（留空 = 不改）" : "sk-…"}
                  />
                  <button
                    type="button"
                    disabled={!keyDraft.trim()}
                    onClick={async () => {
                      if (await c.write("approval.api_key", keyDraft.trim())) setKeyDraft("");
                    }}
                    className={secondaryButton}
                  >
                    保存
                  </button>
                </Row>
              )}
            </>
          ) : (
            <Row label="模型" keyHint="approval.model" desc="挑不带思考、响应快的小模型；不选 = 用当前会话的模型">
              <Select
                width={280}
                value={inCatalog(model) ? model : ""}
                options={[{ value: "", label: "跟当前会话的模型" }, ...models.map((m) => ({ value: m.id, label: m.label }))]}
                onChange={(id) => void c.write("approval.model", id || null)}
              />
            </Row>
          )}
        </Card>
        {systemOneMissing && systemOneMissing.length > 0 && (
          <Banner kind="warn">还没填{systemOneMissing.join("、")}：判断会失败，所有拿不准的操作都会来问你。</Banner>
        )}
        {protocol === "llm_json" && (
          <Banner kind="warn">
            带思考的生成式模型做判断很难稳定：一次要几秒到几十秒，常常判不成（判不成就问你，不会因此放行）。只作保守兜底，有条件请用 SystemOne。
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
