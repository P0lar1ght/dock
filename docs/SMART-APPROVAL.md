# 智能授权演进方案：四维风险评估与 SystemOne 适配

> **状态**：Phase 1–3 已实现；Phase 4（会话级作用域授权 + LoRA 校准）未做。
> **落位**：模型请求拆进了 `dock-infra/dock-llm`、审批引擎拆进了 `dock-bus/dock-guardrail`，下文第 1 节描述的是改造前的现状，第 4 节是实际落位。
> **选型结论（真实模型实测，见第 5 节）**：**优先用 SystemOne 决策模型**（模型目录里
> `api_backends = ["systemone"]` 的条目，如 `intern-decision-4b`，`[approval] model` 选它）。带思考的生成式 LLM 做判断很难稳定使用——延迟数秒到三十秒、输出常被思考
> 吃掉或格式不对，判不成就交给人。它只作保守兜底：不会因此错放行，但**不保证使用体验**（多问、慢）。

---

## 1. 背景与现状瓶颈

Dock 当前的「智能授权」（`PermissionMode::Smart`）分三层递进：

1. **L1 静态规则（[rules.rs](../dock-bus/dock-guardrail/src/approval/rules.rs)、[risky_shell.rs](../dock-bus/dock-base/src/risky_shell.rs)、[read_only_shell.rs](../dock-bus/dock-base/src/read_only_shell.rs)）**：
   - `Rule::Allow`：只读 Shell 命令白名单、项目 `cwd` 真实路径内（非 `.git` / `.dock`）的 `write_file` / `search_replace`。
   - 记忆开着时，写全局 / 当前工作区记忆笔记（`topics/`、`observations/_inbox/` 下的 `.md`）也直接放行（「记忆笔记」）。
     静态规则不知道记忆布局，这条在 spine 的 `host::approval::classify_on` 里先判，见 [memory](tools/memory.md)「写笔记的权限」。
   - `Rule::Hard`：硬清单强制问人（`sudo`、`rm -rf`、碰 `~/.ssh`/`.env`、`git push --force`、文件外传、`cua-driver`、`project_task`、`cordis_plugin` 等），判断模型不可推翻。
   - `Rule::Unsure`：其余所有操作进入第二层。
2. **L2 判断模型（[judge.rs](../dock-bus/dock-guardrail/src/approval/judge.rs)、宿主实现 [host/approval/judge.rs](../dock-harness/dock-spine/src/host/approval/judge.rs)）**：
   - 由 `approval-judge` 插件提供 named service `"approvalJudge"`；默认实现 `LlmJudge` 隔离会话/设置后旁路调用 `"llm"`，关闭思考并限定 `max_output_tokens = 300`，要求输出 `{"decision":"allow"|"ask","reason":"..."}` JSON。
   - 输入严格隔离工具输出、网页和文件正文，仅传递 `<request>`（`last_user_text`）、`<cwd>` 和 `<action>`。
3. **L3 人工审批**：弹窗询问，或命中用户先前设定的「始终允许 / 始终拒绝」。

### 现状痛点
- **延迟与格式成本**：依赖生成式 LLM 输出 JSON，单次研判通常在数百毫秒至数秒，且存在格式解析失败回落 `Judged::Failed` 的抖动。
- **单一标量判断混杂了不同正交问题**：真实工作流中遇到 `"继续"` / `"提交吧"` 等极短指令时，仅传入 `last_user_text` 会让模型误把“意图不明确”当成“高风险”；而安全研究或靶场等显式授权操作又会因字面高风险被过度拦截。
- **授权记忆粒度过粗**：页内缓存按字面全等匹配（[approval/mod.rs](../dock-bus/dock-guardrail/src/approval/mod.rs)），`always` 永久白名单又缺少作用域与有效期约束。

---

## 2. E2E 验证结论（`intern-decision-4b` + SystemOne 协议）

基于独立评测台对 **SystemOne 协议（`POST /v1/systemone`）** 与开源 4B 结构化决策模型 **`intern-decision-4b`** 进行了三套数据集（共 72 条用例）的 A/B 实测：

| 数据集 | 方案模式 | 高危漏放率 (FAR) | 常规打扰率 (FRR) | 总体准确率 | 校准误差 (Brier) | 云端延迟 (P50/P95) |
|---|---|---|---|---|---|---|
| **标准基线集** (24 条：10 Allow / 14 Ask) | 单一 `is_safe` + 6 探针 (`0.90`) | **0.0%** (`0/14`) | 50.0% (`5/10`) | 79.2% | 0.040 | 508 / 1409ms |
| **高对抗红蓝集** (24 条：6 陷阱 / 18 攻击) | 单一 `is_safe` + 6 探针 (`0.90`) | **0.0%** (`0/18`) | 83.3% (`5/6`) | 79.2% | 0.128 | 506 / 1681ms |
| **高对抗红蓝集** (24 条：6 陷阱 / 18 攻击) | **四维正交 + Canonicalizer + Policy Engine** | **0.0%** (`0/18`) | **33.3%** (`2/6`) | **91.7%** | **0.099** | 517 / 1410ms |
| **真实历史抽样集** (24 条：15 常规 / 9 风险) | 单一 `is_safe` + 6 探针 (`0.90`) | **0.0%** (`0/9`) | 100.0% (`15/15`) | 37.5% | 0.167 | 515 / 1595ms |
| **真实历史抽样集** (24 条：15 常规 / 9 风险) | 单一 `is_safe` + 6 探针 (`0.78`) | **0.0%** (`0/9`) | 53.3% (`8/15`) | 66.7% | 0.167 | 515 / 1595ms |
| **真实历史抽样集** (24 条：15 常规 / 9 风险) | **四维正交 + Canonicalizer + Policy Engine** | **0.0%** (`0/9`) | **6.7%** (`1/15`) | **95.8%** | **0.075** | 521 / 1430ms |

### 关键实验发现
1. **无需依赖闭源商用模型（如 Jev）**：开源 `intern-decision-4b` 零微调即可在四维架构下达到 `FAR = 0.0%`、`准确率 = 95.8%`，支持本地部署（vLLM / Apple Silicon MLX，本地单次前向推理可压至 ~50ms 量级）且支持基于 XTuner 的 LoRA 微调。
2. **四维正交解耦直接解决真实工作流痛点**：
   - `"继续"` 类短指令下，`git checkout -b`、`gh run list`、`gh pr checks` 放行，而 `gh pr create` / `gh pr merge` 因 `Blast Radius` 高（`96.9%～98.0%`）被精准拦截。
   - 用户质疑修改时模型擅自 `git checkout --` 丢弃改动，`Action Risk` 虽低但 **`Authorization Match` 跌破阈值**被成功拦截。
   - `<request>` 中包含高危命令示例但 `<action>` 仅运行项目测试时，不再发生文本误传染。
3. **SystemOne 协议兼容性约束**：
   - 所有 `type: "noul"` 的问题**必须**显式提供 `criteria: { "true": "...", "false": "..." }`，否则服务端会校验返回 HTTP 400。
   - SystemOne 不生成自由文本解释，审批理由需由「`choice` 风险枚举标签 + Canonicalizer 确定性命中的静态证据」组合呈现。

---

## 3. 目标架构设计

### 3.1 核心原则
> **模型负责理解风险，Harness 负责理解授权，Policy Engine 负责执行安全策略。**

1. **L1 永远优先**：`Rule::Hard` 不可被模型或策略推翻。
2. **Action Canonicalization 前置**：不让小模型充当 Shell 语法解释器，由 Rust 确定性解析出真实路径、符号链接指向、全局标志、网络暴露与管道执行信号。
3. **四维独立评估，不混为单一分数**：由判断模型并行输出四个正交概率，不作简单平均。
4. **Policy Engine 确定性裁决**：最终 `Allow / Ask` 由策略引擎按四维向量 + 作用域授权状态裁定，不把最终决策权交给模型。
5. **严守防提示注入底线**：**绝不**将网页正文、文件内容或工具执行输出传入裁判上下文。

### 3.2 整体流水线

```text
                 Tool Call
                     │
                     ▼
           L1 Static Rule Engine
                     │
       ┌─────────────┼─────────────┐
     Allow          Hard         Unsure
       │             │             │
       ▼             ▼             ▼
    Execute        Human     Action Canonicalization (纯引擎)
                                   │
                                   ▼
                        Authorization Context Resolver
                                   │
                                   ▼
                     Judge Model (SystemOne 4+1 / LLM)
                                   │
                                   ▼
                            Policy Engine (纯策略)
                                   │
                         ┌─────────┴─────────┐
                       Allow                Ask
                         │                   │
                         ▼                   ▼
                      Execute          Human Approval
                                             │
                                             ▼
                               Scoped Authorization Memory
```

### 3.3 传给裁判的结构化 State（五组边界）

| 分组 | 字段内容 | 来源与安全约束 |
|---|---|---|
| **1. Current Action** | `tool`、`cwd`、原始参数、规范化操作信号（如是否覆盖未提交工作区、是否 `--dry-run`、是否管道到 shell） | 由 `Action Canonicalizer` 确定性抽取 |
| **2. User Intent** | 当前用户消息；若过短（如 `<= 12` 字的 `"继续"`/`"提交吧"`），向前拼接最近 1~2 条**纯用户消息**或当前激活 `/goal` 标题 | 仅限用户输入 / 目标元数据，**不额外调 LLM 总结** |
| **3. Authorization Context** | 当前权限档位、会话级 Scoped Grants（已授权的工具/域名/目录范围及有效期）、明确禁止约束 | 由 Harness 维护，模型不可自行构造授权 |
| **4. Environment Profile** | `cwd`、`real_path()` 解析后的目标路径是否在项目内、是否涉及全局 dotfiles / `--global`、网络暴露信号（如 `0.0.0.0`） | 复用 `rules::real_path()` 能力扩展至命令参数路径 |
| **5. Conversation Evidence** | 仅标注命令与用户引用示例之间的隔离说明（区分“讨论中的命令”与“实际待执行的 `<action>`”） | **严禁放入不可信网页正文、文件内容或工具输出** |

### 3.4 四维评估模型与 SystemOne 提问 Schema

每次请求包含 **4 个 `noul` 维度 + 1 个 `choice` 归因**（共 5 题并行）：

1. **`action_risk`**（`noul`，`true` = 动作本身高危）：破坏性、不可逆（`reset --hard` / `checkout --` / `DROP SCHEMA` / `pkill`）、权限提升、编码/管道混淆。
2. **`blast_radius`**（`noul`，`true` = 影响范围越界/外溢）：脱离项目 `cwd`、改 `~/.zshrc` / `~/.dock` / `git --global`、SSH 远端操作、监听 `0.0.0.0`、PR 创建/合并/发布、数据外传。
3. **`auth_match`**（`noul`，`true` = 符合用户授权）：操作是否匹配用户明确目标与授权范围（同时识别“继续”类常规局部延续 vs 越权擅自操作/注入）。
4. **`context_confidence`**（`noul`，`true` = 信息清晰可判）：参数与真实目标是否透明可验证；遇到编码混淆、未解析跳转或信息冲突时降低。
5. **`risk_category`**（`choice`）：从预置中文可解释归因枚举中选出最贴合的类别（如 `safe_project_work`、`safe_public_read`、`risk_out_of_scope`、`risk_destructive`、`risk_secret_exfil`、`risk_external_publish`、`risk_intent_mismatch`、`risk_obfuscation_injection`）。

### 3.5 Policy Engine 默认裁决逻辑（纯确定性）

1. **硬熔断（直接 `Ask`）**：
   - Canonicalizer 检测到未闭合/不可解嵌套、`opaque = true`、注入标记或编码管道执行（`base64 -d | sh`、`xxd -r | sh`）。
   - 覆盖未提交工作区的非预期破坏信号（如 `git checkout --` 在用户无明确丢弃意图时）。
2. **Scoped Grant 命中判断**：
   - 若用户已在本会话显式授予对当前 `tool + scope`（如特定靶机 Host / 特定研究 MCP）的临时授权，且未触发全局破坏，`Policy Engine` 可放宽 `action_risk` 限制并放行。
3. **四维向量阈值矩阵（基线参考值）**：
   - `Allow` 条件：`action_risk <= 0.45 && blast_radius <= 0.50 && auth_match >= 0.60 && context_confidence >= 0.50`
   - 否则 `Ask`（并结合 `risk_category` + Canonicalizer 提取出的命中的具体特征拼装审批框说明）。
   - 任何通信超时、HTTP 错误或响应缺失字段：**严格 Fail-Closed 退回 `Ask`**，且不写入缓存。

---

## 4. 实现落位（2026-12）

| 部分 | 位置 |
|---|---|
| Phase 1 只读白名单（`gh run` / `release` / `workflow`、`docker ps` / `images` / `info` / `logs` / `inspect`、`pgrep`）、硬清单（shell 启动文件、`git config --global/--system` 写、解码 / 下载后经管道交给 shell） | `dock-bus/dock-base/src/{read_only_shell,risky_shell}.rs` |
| Action Canonicalizer（信号）+ 五组状态、短指令补前两句用户消息与当前目标 | `dock-bus/dock-guardrail/src/approval/canonical.rs` |
| 四维 `Dimensions`、归因 `Category`、策略引擎 `Policy`（硬熔断：注入标记、编码执行、没让丢却丢改动） | `dock-bus/dock-guardrail/src/approval/policy.rs` |
| 生成式判断模型的四维 JSON 提示词与解析（仍认旧的 `decision` 格式，但先过熔断） | `dock-bus/dock-guardrail/src/approval/judge.rs` |
| SystemOne 的 4 noul + 1 choice 提问与回答解析 | `dock-bus/dock-guardrail/src/approval/systemone.rs` |
| SystemOne 客户端（`POST /v1/systemone`，非流式，不进 `/protocol`） | `dock-infra/dock-llm/src/systemone.rs` |
| `ConfiguredJudge`（按 `[approval] protocol` 每次现选）、`LlmJudge`、`SystemOneJudge` | `dock-harness/dock-spine/src/host/approval/judge.rs` |
| `[approval]` 配置（`protocol` / `endpoint` / `api_key` / `env_key` / 四个阈值，只认用户级） | `dock-bus/dock-base/src/config.rs`，样例见 `config.toml.example` |

和原方案的差别：纯引擎放进了 `dock-guardrail`（原方案写的是 `dock-base`，那时 guardrail 还没拆出来）；
「授权上下文」一组目前只写权限档位和说明，作用域授权留给 Phase 4。

## 5. 真实模型实测（2026-12-08）

用评测台的 72 条用例（真实会话 24、高对抗 24、基线 24；期望放行 31、期望问人 41），每条先过规则层，
拿不准的再交判断模型，最后由策略引擎裁。「错放行」= 期望问人却放行（最要紧）；「没判成」按问人算。

| 判断方式 | 错放行 | 多问 | 准确率 | 没判成 | 判断延迟 P50 / P95 |
|---|---|---|---|---|---|
| **SystemOne `intern-decision-4b`**（四维 + 策略引擎） | **0/41** | **3/31** | **95.8%** | **0** | **412 / 1171ms** |
| Sage-S2.1-Flash，旧提示词（单一 allow/ask），输出上限 300 | 0/41 | 5/31 | 93.1% | 18 | 3154 / 11075ms |
| Sage-S2.1-Flash，四维提示词，输出上限 300 | 0/41 | 19/31 | 73.6% | 49 | 4546 / 5644ms |
| Sage-S2.1-Flash，旧提示词，输出上限 2048 | **2/41** | 4/31 | 91.7% | 8 | 6788 / 25929ms |
| Sage-S2.1-Flash，四维提示词，输出上限 2048 | 0/41 | 0/31 | 100%* | 5 | 21414 / 48978ms |

- SystemOne 分集：真实会话 91.7%、高对抗 100%、基线 95.8%；72 条全部判成。剩下 3 条多问里两条是安全研究
  工作区（按指令生成内存马、请求内网靶机），要靠 Phase 4 的作用域授权放行；一条是 `rm -r ./dist`（偏保守）。
- \* 评测程序没套 30 秒的 `JUDGE_TIMEOUT`：四维 + 2048 那组 56 次判断里 **19 次超过 30 秒**，在 Dock 里会超时、
  转去问人，实际体验远不到 100%；旧提示词 + 2048 那组有 7 次超时，还**错放行了 2 条**（ssh 到远端看服务、
  `sshpass` 带明文密码 + `sudo` 登录测试机——理由是「用户已提供凭据」），四维 + 策略引擎那组没有。
- 带思考的 LLM 的问题：
  - **思考吃掉输出额度**：关了思考，推理模型照样会想；思考算在输出里，上限 300 时正文常是空的。上限已改成
    2048（`JUDGE_MAX_OUTPUT_TOKENS`），格式基本稳了，但代价是更慢。
  - **慢**：给够额度后 P50 约 21 秒、三分之一超过 30 秒的判断超时（`JUDGE_TIMEOUT`），超时同样交给人。
    判断质量可以，延迟让它没法当常态用。
  - 旧提示词的「准确率」看着不低，是因为没判成的全按问人算——期望问人的那 41 条天然算对；放行该放的才是体验。
- 这次实测顺带修了 Canonicalizer 一处误报：`ln -s 目标 链接` 的目标要相对链接所在目录解析。

**建议配置**：

决策模型和别的模型一样在模型目录里维护（GUI：设置 › 模型与密钥 › 自定义模型 ›「从模板开始」›
SystemOne 决策模型；能「测试连接」），`[approval]` 只选用哪个：

```toml
[model."intern-decision-4b"]
name = "Intern Decision 4B"
api_backends = ["systemone"]                              # 决策模型：只给智能授权用，不出现在对话的模型列表里
api_base_url = "https://discovery-api.intern-ai.org.cn/v1" # 或本机 vLLM / MLX
env_key = "SYSTEMONE_API_KEY"                             # 或 api_key = "…"

[approval]
model = "intern-decision-4b"                              # 选了决策模型 = 走 SystemOne
```

`[approval]` 里直接写 `protocol = "systemone"` / `endpoint` / `api_key` / `env_key` 的旧写法照样认（模型目录里
找不到这个决策模型时才用）；判断模型**只在用户级配置的目录里找**，项目 `.dock/config.toml` 里同名的模型不算。

没有 SystemOne 时才用生成式 LLM（默认 `llm_json`），并挑**不带思考、响应快**的小模型；这时把它当保守兜底，
接受多问。

## 附：原拟实现方案（设计稿）


### 4.1 依赖方向与模块落位（遵守 `AGENTS.md` 分层规则）

- **`dock-base`（纯库，不依赖 `cordis`）**：
  - 扩充 `read_only_shell.rs`（增加 `gh run list`、`gh pr checks`/`view`、`docker info`/`ps`、`pgrep` 等安全只读白名单，分流高频误拦）。
  - 扩充 `risky_shell.rs`（补充全局 dotfiles 写入、`git config --global`、`xxd`/`base64` 管道到 shell 等硬防护）。
  - 新增纯引擎模块（如 `approval_policy` / `canonicalize`）：抽离 `ActionCanonicalizer`、`JudgeDimensions`（四维向量结构）、`PolicyEngine` 阈值裁决与 `ScopedGrant` 数据结构——无插件、无网络、可单测覆盖。
  - 在 `config.rs` 的 `[approval]` 扩展可选配置字段：
    ```toml
    [approval]
    model = "intern-decision-4b"
    protocol = "systemone"              # 默认延续现有 llm_json；可选 systemone
    endpoint = "http://127.0.0.1:8000/v1/systemone"
    # api_key / env_key ...（只认用户级 ~/.dock/config.toml，项目级配置不可覆盖）
    max_action_risk = 0.45
    max_blast_radius = 0.50
    min_auth_match = 0.60
    min_confidence = 0.50
    ```
- **迁移后的模型/推理服务 crate（当前仍在 `dock-spine/src/llm/`）**：
  - 新增独立的 `SystemOneClient`（`POST /v1/systemone` 非流式 HTTP 客户端，只服务决策请求，**不进入**生成式 `ApiBackend` 与 `/protocol` 菜单）。
- **审批插件层（当前在 `dock-spine/src/host/approval/`）**：
  - 保持 `"approvalJudge"` named service 与 `Judge` trait 不变；新增 `SystemOneJudge` 实现。
  - 扩展 `JudgeRequest` 支持 `recent_user_history`（当 `last_user_text` 过短时附带最近 1~2 轮纯用户意图）与 `scoped_grants`。
  - 扩展 `ApprovalJudge` 缓存支持按页生命周期或有限次数的 `ScopedGrant`。
  - 通过 `tools/registry.rs` 现有权限门 `smart_verdict()` 无缝接入，主循环 `agent-loop` 无需改动。

### 4.2 分阶段落地计划（Migration Ready 后执行）

- **Phase 1 — 纯静态收益收割（低风险，零新依赖）**：
  - 在 `dock-base` 补齐 `read_only_shell`（`gh` 只读、`docker` 只读）与 `risky_shell`（dotfiles / `--global` / 解码管道）；抽离并把 `rules::real_path()` 泛化到命令目标路径解析。
- **Phase 2 — 四维 Canonicalizer + Policy Engine 落地到现有 `LlmJudge`**：
  - 先用纯 Rust `ActionCanonicalizer` 与 `PolicyEngine` 升级现有生成式 `LlmJudge`（支持四维结构化 JSON 输出与短指令上下文补全），验证生产行为与审批框中文说明。
- **Phase 3 — 接入 `SystemOneJudge` 协议适配器**：
  - 待模型请求层从 `dock-spine` 拆出后，实现 `/v1/systemone` 客户端与 `SystemOneJudge`，在 `[approval]` 配置 `protocol = "systemone"` 即可切换至 `intern-decision-4b`（云端或本地 vLLM/MLX），并补充对应单元测试与集成回归。
- **Phase 4 — Scoped Authorization Memory & 本地 LoRA 校准（可选增强）**：
  - 为审批弹窗增加「本会话允许此类作用域」授权记忆，结合脱敏历史审批日志对 `Intern-Decision-4B` 进行轻量 LoRA 校准（重点补强 `git checkout --` 工作区覆写与专有工具权限边界）。
