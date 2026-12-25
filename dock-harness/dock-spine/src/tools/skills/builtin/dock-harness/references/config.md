# Dock 怎么配

## 配置文件

配置按顺序合并，同键后者覆盖：

1. `$DOCK_HOME/config.toml` — 用户全局（`DOCK_HOME` 未设时是 `~/.dock`）
2. `{cwd}/.dock/config.toml` — 项目级

config.toml 可能含明文 `api_key`：不要提交进仓库，不要在回复里回显。

## 模型

```toml
[models]
default = "<model-id>"

[model."<model-id>"]
name = "显示名"
api_base_url = "https://…/v1"
api_backends = ["responses", "chat_completions"]   # 端点支持哪几条协议
api_model = "上游真实模型名"        # 省略时用 <model-id>
api_key = "…"                       # 或用 env_key 从环境变量取
env_key = "MY_API_KEY"
context_window = 128000

# 协议块：只在某条 wire 上覆盖连接（入口不同时用）
[model."<model-id>".messages]
api_base_url = "https://…/anthropic"

# 单价：USD / 百万 token，写了 /usage 才算得出金额
[model."<model-id>".pricing]
input = 0.28        # 未命中输入
cache_read = 0.028
cache_write = 0.28  # 省略则按 input
output = 0.42
```

- `api_backends` 是**一个端点支持的协议列表**，第一条 = 切到该模型时的默认。
  可选值 `responses`、`chat_completions`（OpenAI 风格）、`messages`（Anthropic
  风格）。声明多条后用 `/protocol` 现场切，不用为了换协议再配一行重复的模型。
- 单数 `api_backend = "…"` = 只支持这一条。**两个都不写默认 `responses`**，
  所以只开 /chat/completions 的端点（自建代理、本地 ollama、多数长尾模型）必须
  显式写 `api_backend = "chat_completions"`，否则会打到不存在的路径。
  两个键都写时，单数当默认提到队首。
- `[model."<id>".<协议>]` 协议块：同一端点各协议入口不同时用（DeepSeek 的
  OpenAI 侧是 `https://api.deepseek.com`，Anthropic 侧是 `…/anthropic`）。只能
  覆盖三个**连接**键：`api_base_url` / `auth_scheme` / `api_model`。优先级
  协议块 > 模型级 > 协议默认。协议名接受别名 `resp` / `chat` / `anthropic`。
  能力键（`context_window`、`reasoning*`、`supports_images`、
  `max_output_tokens`、`prompt_cache`）是模型的属性，不随协议变，只写模型级。
- `[model."<id>".pricing]` 单价，USD / 百万 token，四个价位和 `/usage` 的分段
  一一对应。**不内置厂商价格表**——价格变动频繁，猜出来的单价一旦过期就是静默
  给出错误金额。本地算出的金额一律标「约 …（按 config 单价估算）」，不是账单：
  不含分时折扣（DeepSeek off-peak 半价）。上游带了费用则以上游为准。
- `env_key` 指向环境变量名，与 `api_key` 二选一。
- `context_window` 按上游真实值填，驱动上下文占用显示与自动压缩阈值。
- `auth_scheme` 不写就跟着**当前协议**走：`messages` 用 `x-api-key`，另两条用
  Bearer。写了就对该模型的所有协议一律生效（OpenRouter 的 /messages 要显式
  写 `bearer`）。
- 订阅通道（ChatGPT 套餐）登录后，活动账号能用的模型**自动出现在目录里**
  （`chatgpt/<slug>`，不用写 config；`/auth models` 手动重拉）。要改其中一条的参数，
  写同 id 的 `[model."chatgpt/<slug>"]` 逐字段覆盖。
- `auth = "chatgpt"` 让一条手写的模型改走**订阅通道**：密钥不再从 `api_key` /
  `env_key` / `secrets.json` 取，而是向鉴权服务要一份短期 access token，
  请求体也按那条通道的硬约束改写（`store: false`、system 走 `instructions`…）。
  **不能与 `api_key` / `env_key` 同时写**（算配置错误）；挂在 `[provider]` 下面
  时也不继承供应商的密钥。地址由鉴权 provider 给，`api_base_url` 可以不写。
  没写 `auth` 的模型行为一点不变。
  登录用 `/auth`（= `/auth login`）。

## 供应商与密钥

同一家的多个模型共用连接时写 `[provider.<id>]`，模型挂 `provider = "<id>"`：

```toml
[provider.deepseek]
api_base_url = "https://api.deepseek.com"
api_backends = ["chat_completions", "messages"]
env_key = "DEEPSEEK_API_KEY"

[model."deepseek/deepseek-chat"]
provider = "deepseek"
api_model = "deepseek-chat"
context_window = 128000
```

- 供应商只收连接键（`api_base_url` / `api_backends` / `auth_scheme` / `env_key` / `api_key`）和协议块；
  模型自己写了的连接键盖过供应商的。
- `env_key` 先找同名环境变量，没有再找 `$DOCK_HOME/secrets.json` 里同名的那项（桌面端设置页填的
  API Key 存在这里，0600）。**别把密钥写进项目的 `.dock/config.toml`，也别在回复里回显。**

## MCP server

```toml
[mcp_servers.<name>]
command = "…"        # stdio 方式（与 url 二选一）
args = ["…"]
url = "http://…"     # Streamable HTTP 方式
enabled = true

[mcp_servers.<name>.oauth]
scopes = ["…"]
```

会话里用 `/mcps` 查看、开关（写入 config.toml）与 OAuth 认证；HTTP 服务
器的 token 存 `~/.dock/mcp_credentials.json`。

## browser

```toml
[browser]
headed = true   # 缺省 false（无头）
```

`/browser` 驾驶舱里按 `h` 同样切换并写回 config.toml；环境变量
`DOCK_BROWSER_HEADED`（任意非空）强制有头。

## 其它常用节

```toml
[approval]            # 智能授权（只认用户级配置）：model 选判断模型——优先决策模型（[model.X] api_backends = ["systemone"]，稳定快）；对话模型 / 不写 = 生成式兜底（带思考的不稳定）；四个放行阈值
model = "deepseek/deepseek-chat"

[toolset.web_fetch]   # web_fetch 的超时、域名白名单、代理；项目级逐字段覆盖用户级
timeout_secs = 60
proxy_endpoint = "http://127.0.0.1:7890"

[toolset.web_search]  # 搜索来源和顺序；不写 = 全部，按这个顺序，没列的就是关掉
sources = ["kimi", "minimax", "exa", "grok"]   # kimi / minimax 用模型里配的套餐密钥；exa 不填密钥也能用（EXA_API_KEY 可选）；grok 要登录 Grok 订阅

[memory]              # 跨会话记忆，默认关（DOCK_MEMORY=1/0 覆盖）
enabled = true

[hooks]               # 读 Claude Code / Codex 的 command hooks 配置
claude_code = true
codex = true

[sandbox]             # 命令沙箱 = 审计 + 策略 + 可选限制，默认关，只认用户级配置
enabled = false
```

`[sandbox]` 的限制项（`confine`、`network`、`writable_roots`……）和 `[[sandbox.rules]]` 策略、
`[memory.embedding]` 混合检索等完整写法见 Dock 仓库根目录的 `config.toml.example`。改配置前先读用户现在的
`config.toml`，只改要改的那几行。

## 环境变量

| 变量 | 作用 |
|---|---|
| `DOCK_HOME` | 数据根目录（缺省 `~/.dock`）；多实例 / 测试隔离用它 |
| `DOCK_AGENTS_HOME` | 各家 agent 共用的目录（缺省 `~/.agents`，技能在它的 `skills/`）；不跟着 `DOCK_HOME` 走，隔离环境要另外指 |
| 模型 `env_key` 指向的变量 | 该模型的 API key |
| `GROK_MAX_CONCURRENT_SUBAGENTS` | 子代理并发上限 |
| `GROK_SUBAGENT_LIMIT_BEHAVIOR` | 并发满时 `queue`（排队，缺省）或 `fail`（拒绝 spawn） |
| `DOCK_BROWSER_HEADED` | 非空即强制有头浏览器 |
| `DOCK_BUNDLED_DIR` | 只给改 Dock 源码的人。绝对路径，指到自己克隆里的 `dock-harness/dock-spine/src/tools/dynamic_runner/builtin`。同名 `source.rhai` 盖住二进制里的那份，`cordis_plugin reload <id>` 即生效。不改 Dock 源码就不要设 |

## `$DOCK_HOME` 布局

```
$DOCK_HOME/
  config.toml               用户配置
  sessions/<cwd-key>/<id>/  会话存档（meta.json + chat_history.jsonl）
    subagents/<agent-id>/   子代理的对话（subagent.json + chat_history.jsonl）
  skills/                   用户技能
  bundled/skills/           内置技能缓存（应用自带，可改；同名被更高层覆盖）
  bundled/plugins/          自带策略插件（编译进去的，启动时写过来；`plugin.toml` 的停用留在这里）
  plugins/                  用户级插件（同名盖住自带的）
  workflows/                用户 workflow 脚本
  bundled/workflows/        内置 workflow 缓存
  presets/                  用户 Agent 预设
  mcp_credentials.json      MCP OAuth 凭据
```

## 技能目录（同名后者覆盖）

1. `$DOCK_HOME/bundled/skills/`（内置，最低）
2. `~/.agents/skills/`（各家 agent 共用：Codex、Cursor 等也读，`npx skills add -g` 装在这）
3. `{cwd}/skills/`
4. `~/.dock/skills/`
5. `{cwd}/.agents/skills/`
6. `{cwd}/.dock/skills/`

新装、删掉、改过的技能下一轮就生效，不用重启。

技能是「目录 + `SKILL.md`」，frontmatter 支持 `name`、`description`、`aliases`、
`when-to-use`、`paths`、`user-invocable`、`disable-model-invocation`（写法见 `skills.md`）。
带 `paths:` 的技能渐进披露：匹配文件被触碰前不进技能列表、`skill` 工具
也拒载；用户 `/name` 不受限。`/skills` 查看当前全部技能。

用户不想要的技能可以关掉：桌面端 设置 › 技能 的开关，或用户级 `config.toml`（项目里写了不算）：

```toml
[skills]
disabled = ["~/.dock/skills/release-notes"]   # 技能目录，绝对路径或 ~/ 开头
```

关掉的当作不存在（目录、`/name`、`skill` 工具都没有）；同名技能别的层还有一份的，用那一份。
共享目录里的技能只想让 Dock 不用时，也是关掉它；删了 Codex 那边也没有了。

## Workflow

Rhai 脚本目录（同名不覆盖已有）：内置 → `{cwd}/.dock/workflows/<name>.rhai`
→ `~/.dock/workflows/`。`/<工作流名> [参数]` 直接执行，不经模型。

## Agent 预设

预设就是「目录 + `agent.yml`」，加一个目录就多一个 Agent，不必改代码。
覆盖顺序：内置 < `~/.dock/presets/<id>/agent.yml` < 项目
`.dock/presets/<id>/agent.yml`。`/preset` 打开名册：`n` 新建、`d` 复制、
`a` 应用、`x` 删除。子代理写在预设的 `agents/<type>.yml`（人设 + 工具
允许名单），写完在会话里即刻生效。
桌面端在侧栏「Agent 预设」页里建和改。
用户要你新建或改一个预设：照 `presets.md` 来（问清、起草、确认后才写盘），
那里有全部字段（技能 / MCP 服务 / 行为插件 / hooks 的范围、分组、共享状态、开场示例等）。
