# CLI / TUI

对照当前 `dock-tui` 斜杠目录与 overlay，不是愿望列表。硬规则见 [AGENTS.md](AGENTS.md)，架构见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。**模型工具**记在 [TOOLS.md](TOOLS.md)；本文件只记人操作的命令、快捷键、overlay、底栏。

用户可见文案中文；Grok 底栏那种短 hint（`Enter:send`）保持英文无空格。

进程入口（`cargo run -p dock-cli -- …`）：`--resume` 恢复本 cwd 最近一次落盘会话，`--resume <id>` 指定 id，`--help` 看用法。`dock serve --origin <origin> [--application <id>] [--bind <addr>]` 是给父进程（桌面 GUI）用的**无头**入口：不挂 TUI，网关挂载即在回环上监听（默认 `127.0.0.1:0` 由 OS 分配端口）；stdout 一行一个 JSON——先 `{"event":"ready","ws":…,"ticket":…}`，之后 stdin 每写一行 `{"cmd":"ticket"}` 回一张新 ticket；stdin 关闭即退出。ticket 只经这条管道交给父进程，不开放 HTTP 领取，也不留下 Origin 绑定。对话在 `$DOCK_HOME/sessions/<cwd-key>/<id>/`（`meta.json` + `chat_history.jsonl`），不是项目 `.dock/`。

装机与维护子命令（不起 TUI）：`dock init`、`dock doctor`、`dock upgrade` / `dock update --check`、`dock check`，见下节。

---

## 装机 / 诊断 / 升级

| 命令 | 行为 |
|---|---|
| `dock init` | 幂等创建 `$DOCK_HOME`（默认 `~/.dock`，尊重 `DOCK_HOME`）。**仅当** `config.toml` 不存在时写入最小骨架；已存在则跳过、绝不覆盖。骨架只用 `env_key` 占位，不写明文 `api_key`。模型未配齐时打印下一步（编辑 config、设环境变量、参考 `config.toml.example`、再跑 `dock doctor`） |
| `dock doctor` | 中文汇报：PATH / 当前二进制、`$DOCK_HOME/config.toml` 是否存在、模型目录是否可用、macOS quarantine、Linux glibc 提示、`--version` 自检。全部通过 exit 0，有问题非 0 |
| `dock upgrade` | 从 GitHub Release 拉预编译包：下载 → sha256 → 同目录随机名 `.dock.new.*` → `rename` → `--version`（与 `install.sh` 同原子路径）。若检测到其它 `dock` 进程或 `$DOCK_HOME` 下**正被持有**的锁（如 `schedules.json.lock`、sessions 下 `*.lock`；锁文件用完不删，只看锁不看文件在不在），拒绝升级并要求 `--force` |
| `dock schedule list` / `run <id> [--input <文本>]` / `pause <id>` / `resume <id>` | 从命令行（脚本、git hook、本机 CI、快捷指令）看 / 跑 / 暂停定时任务。直接读写 `$DOCK_HOME/schedules.json`（同一把 `flock`），不经网关：持有任务的 Dock 一秒内照办；没有 Dock 在运行时 `run` 记下来，下次打开 Dock 接管时马上跑（`list` 里标「没有 Dock 在跑」）。`run` 不占次数、不动排期，`--input` 附在这次的提问上给模型看。id 可以只写不重的开头几位；找不到 / 有歧义时报错并 exit 1 |
| `dock check plugin <目录> [--call <工具名> [<JSON>]] [--pre-execute <工具名> <JSON>]…` / `workflow <脚本.rhai> [--args <JSON>] [--budget <N>]` / `preset <预设目录>` | 不开会话、用 Dock 自己的规则检查扩展，跑在一棵离线树上（`install_offline`：真实工具表与插件宿主，不连 MCP、不装磁盘插件、不起定时任务）。`plugin` 和 `cordis_plugin reload` 同一条路编译、跑 `apply`、列出登记了什么（不写信任记录、不改 `enabled`），`--call` 再真调一颗工具（30 秒超时），`--pre-execute` 只跑一次 `tools/pre-execute` 看钩子的裁决（放行 / 要确认 / 拒绝 / 改写，工具不执行）；`workflow` 即 `workflow` 工具的 `validate_only`（不给 `--args` 时引擎用占位参数，测缺参数分支传 `null`），另外列出流程图、运行卡缺的展示说明在哪一行（`title`、`// @flow` 等，不影响通过）；`preset` 按加载规则查 `agent.yml` + `agents/*.yml`，另报拼错的键、不存在的工具名、按需工具不在允许名单里、写坏被当成空角色的子代理文件等。通过 exit 0，有问题 1，用法错 2。内置技能 `dock-harness` 的 `scripts/check.sh` 经 `$DOCK_BIN` 调它 |
| `dock upgrade --check` / `dock update --check` | 只对比当前与远端版本，**不改二进制**。`dock update`（无参或带 `--check`）**只检查、不安装**；真正升级只用 `dock upgrade` |

环境变量（与 `install.sh` 对齐）：

| 变量 | 作用 |
|---|---|
| `DOCK_HOME` | 数据目录（config / sessions / secrets） |
| `DOCK_INSTALL_DIR` | 二进制安装目录（默认 `~/.local/bin`） |
| `DOCK_VERSION` | 指定要装的版本 tag |
| `DOCK_BASE_URL` | 覆盖下载基址（本地干跑 / 调试） |
| `DOCK_CHANNEL` | `stable`（默认）走 latest；`pre` **必须**有 GitHub prerelease，否则硬失败（exit ≠ 0），**禁止**回落正式版 |
| `DOCK_UPGRADE_REMOTE_VERSION` | 调试用：短路远端版本（测试 `--check`） |
| `DOCK_UPGRADE_RELEASES_JSON` | 调试用：代替 GitHub releases 列表 JSON（测 `DOCK_CHANNEL=pre`） |
| `DOCK_SKIP_INIT` | `install.sh` 设为 `1` 时跳过装完后的 `dock init` |

**架构师拍板（进行中 / 通道 / update）：**

1. 「进行中会话」= 其它 `dock` 进程 + `$DOCK_HOME` 下正被持有的 `*.lock`（含 `schedules.json.lock`）；**不加** sessions 最近写入启发式。
2. `DOCK_CHANNEL=pre` 且 GitHub 无可用 prerelease → **硬失败**，不回落 latest。
3. `dock update` 无参只做 `--check`；升级只用 `dock upgrade`。

一键安装脚本 `install.sh` 分三阶段输出进度（下载 / 安装 / 初始化）；TTY 下有阶段标题与 ✓/✗，下载时显示进度条、速度与剩余时间（还没收到数据时显示「连接中… Ns」）；管道非 TTY 降级为朴素行，下载完只打一行大小与平均速度。装完默认调用 `dock init`。

---

## 斜杠

命令表是 spine 的 `"slash"`：宿主无关的命令由各功能插件登记并带 handler（`/goal` 在 goal、`/model` `/effort` 在 settings、`/new` `/resume` 在 session……），终端和 `embed-sdk` 跑的是同一份，**桌面端不用它**（见下面「桌面端的命令」）（TUI 发 `Effect::RunCommand`，把结果落成闪一句 / 文本浮层 / 填输入框 / 选择器）；只有终端画得更丰富的几条保留终端自己的画法：`/resume` 选择器、`/help`、`/usage` 面板、`/workflow` 运行面板、`/goal status|edit` 目标面板、`/protocol` 空参数或打错名字时的选择器。终端专属的（开浮层、`/quit`、`/cd`……）由 TUI 的 `tui.commands` 从 `dock-surfaces/dock-tui/src/slash/mod.rs` `CATALOG` 登记。下拉顺序与参数补全仍按 `CATALOG`。别名也能提交。动态插件可以通过 `"slash"` **追加**命令（工厂 `slash` 或 Rhai `host.register_slash`），不能盖掉表里的命令。追加的命令出现在下拉补全和 `/help`；`prompt` 种会填入或发送模板（`{args}` 换成键入的参数），`overlay` 种打开只读标题+正文 overlay，`slot` 种打开已登记的 `tui.slots` id（`text` = 插槽 id），`tool` 种直接跑 live 工具（`text` = 工具名；参数：空=`{}`、以 `{` 开头=原始 JSON、否则 `{"args":"…"}`）：整行当一条消息发出去，`agent/pre-step` 认出它（`PreStep::command`），这一轮只跑这一颗工具、不经模型；用户那句话和结果都在会话里，模型之后看到的是一条说明。在跑就排队。消息从哪来都认（输入框、定时任务、别的会话派来的）。停掉该动态 Plugin 或退出进程后，**会话**额外命令消失；磁盘永久插件会在下次启动时再挂上。

浏览器 `embed-sdk` **不要**为每个斜杠单独适配。Gateway 暴露 `slash/list`（补全目录：`"slash"` 命令表 + 子命令提示 + 追加命令 + 浏览器 `/screenshot*`）和 `slash/execute`（接到 spine / session.port）。JS 只做前缀过滤、截图采集、以及把 `{ kind: filled|notice|menu|capture|submitted|applied }` 画出来。TUI overlay 类命令（`/pair` `/theme` `/preset` `/settings` …）和 **`/cd`** execute 会回 Notice「请在 Dock 终端使用」——list 标 `terminal` 的名字不会改进程状态（`/settings timestamps` 也不会）。这些名字由终端登记，无头的 `dock serve` 没挂 TUI，表里没有它们，按未知命令处理。`/timestamps` `/think` `/model` `/effort` 仍可从浏览器直接改。未知 `/foo` 为 `passthrough`，当作普通 prompt 发给模型。`slash/execute` 的 `threadId` 可以是 `live`（或省略）或任意开着的线程的会话 id，命令作用在那一页。

### 桌面端的命令

终端的命令归终端：桌面端不列、不跑，敲了只说明「这是终端里的」。桌面端敲 `/` 看到的是两样：

- **自己的命令**：在 `dock-gui/src/features/commands` 登记（别的功能在自己的目录里登记，如 `/sandbox`、`/changes`），做的是桌面端的动作。
  `/new` 新对话页、`/resume` 会话搜索、`/goal`、`/schedule`（`/loop 10m …` 预填间隔）、`/context`（含本会话用量，`/usage` 同）、
  `/compact`、`/model`、`/effort`、`/browser`、`/computer`、`/skills`、`/changes`、`/sandbox`。
- **扩展命令**：技能、工作流、插件登记的，各端共用，来自 `slash/list` 里 `kind` 不是 `command` 的条目。和桌面端自己的重名时用自己的。

都不认识的（`/etc 是干嘛的`、路径）当普通消息发。

下拉打开时 Tab 把当前高亮项填进输入框（命令名阶段填 `/命令 `，参数阶段填 `/命令 参数 `）。Enter 在**命令名**阶段填入；空格之后（参数下拉仍开着）Enter 发送并解析 —— 但只要你用 ↑↓ 选过其中一行，Enter 就先把**那一行**填进输入框（再按一下才发），不会把光秃秃的 `/命令` 发出去。无参数命令在名字后空格关闭下拉。有参数目录的命令（`/lsp` `/theme` `/model` `/effort` `/loop` `/settings` `/tab`）空格后继续列出参数：`/lsp s` 可 Tab 到 `status` / `setup`，再 Enter 执行。

| 命令 | 行为 |
|---|---|
| `/settings`（`config` `prefs`） | 设置 overlay；有参数则直接改（`timestamps` / `theme` / `model` / `protocol`）。浏览器 companion 一律拒绝（含带参），请用 `/timestamps` `/think` `/model` `/protocol` `/effort` |
| `/new` | 归档当前会话并清空。账本用量一并清零。归档写入 `$DOCK_HOME/sessions/<cwd>/`。子代理见下「换会话与子代理」 |
| `/model` `/m` | 切换当前模型。**目录只来自 config.toml**，没写就是空的（会提示去 `config.toml.example` 抄）——内置那几条没端点的假条目已删。目录 `[model.<id>].api_backends`（列表，第一条=默认；单数 `api_backend`=只支持这一条；**都不写默认 `responses`**）声明这个端点支持哪几条 HTTP 线，声明多条时 picker 里会带出来；`api_model` 是发给上游的 slug（省略=目录 id）；`auth_scheme` 不写就跟着当前协议走（messages→`x-api-key`，另两条→Bearer；第三方网关的 /messages 多半仍要 `bearer`）。同一端点各协议入口不同时写协议块 `[model."<id>".<协议>]`，只覆盖连接三件套 `api_base_url` / `auth_scheme` / `api_model`（DeepSeek 的 Anthropic 侧是 `…/anthropic`）。能力与默认值不随协议变，只写模型级：`context_window` / `max_output_tokens` / `reasoning` / `reasoning_effort` / `reasoning_efforts` / `supports_images` / `prompt_cache`，**不写就不发那个参数**。切模型会按新模型重新播种推理默认值与协议 |
| `/protocol`（`proto` `wire`） | 在**当前模型声明过的**协议之间切（`responses` / `chat_completions` / `messages`）。空参数或名字打错开 picker，不猜一条发出去；切到没声明的那条会被挡下并提示去 config 里补 `api_backends`。一个端点同时开着 /responses 和 /chat/completions 时用这个，不用再配一个只有协议不同的重复模型条目。运行时状态，不落盘；`/model` 换模型即按新模型的默认重新播种。浏览器 companion 也支持：空参数回一条 notice 列出可选协议 |
| `/auth` | 订阅通道（ChatGPT 套餐；Grok 订阅见下）：`login` / `logout` / `cancel` / `status` / `list` / `use` / `models` / `import`。**不带参数 = 直接开始登录**（打开官方授权页；本地 `127.0.0.1` 回环 + PKCE，登录在后台跑，不占着命令，完成后弹一条提示；同一家同时只跑一个登录，再发起一次 = 换成新的，`/auth cancel` 中断）。`/auth login` 默认重新登录活动账号（登出了也复用它原来的注册），`/auth login new` 再加一个账号，`/auth login <账号>` 指定账号，`identity` = 只要身份不要套餐额度。凭据存 `$DOCK_HOME/credentials/chatgpt/<client_id>.json`（0600，目录 0700），本机 host id 在 `$DOCK_HOME/host_id`。`/auth logout [账号]` 撤销 refresh token、清本地 token，**注册留着**（官方：登出不删已注册的 client）。`/auth use <账号>` 只能切到还登着的账号。**登录后活动账号能用的模型自动并入模型目录**（`chatgpt/<slug>`，存 `$DOCK_HOME/auth_models.json`；切账号重拉、登出 / 没开套餐额度就拿掉，`/auth models` 手动重拉并列出 id；config 里同 id 的 `[model."chatgpt/<slug>"]` 可以逐字段覆盖）。手写的模型条目写了 `auth = "chatgpt"` 也走这条通道（不写照旧走 `api_key` / `env_key`；两者不能同时写）。`/auth import <文件> [provider]` 是 VPS 场景：本地登录后把凭据传过去，远端用它自己的 host_id 接管刷新。整个通道可以用 `DOCK_CHATGPT_SUBSCRIPTION=off` 关掉 |
| `/resume` | 打开会话 picker，恢复本工作区已落盘的会话（进程重启后仍在）。模型与推理强度切回那个会话记的（模型已不在 `config.toml` 目录里就不切）。用量账本不随归档恢复（Grok：新进程 resume 清零）。进程入口 `--resume` / `--resume <id>` 启动时直接恢复。子代理见下「换会话与子代理」 |
| `/pair`（`pairing`） | 浏览器 Origin 配对：第一行开启/关闭回环网关（默认不监听；首选 `127.0.0.1:18991`，占用往上找，同端口再试 `[::1]`）。开启后待批请求可批准，已绑来源可撤销。overlay 显示实际监听地址。首次连接弹出「允许浏览器连接？」；Enter 批准 / `x` 拒绝或撤销（在网关行上 `x` 关闭监听）。浏览器 companion 的 list/execute 限制见上文。CORS 反射任意 Origin：鉴权靠配对 + 回环。Approved 的 poll **不**回 ticket 明文；`POST /v1/pairing/exchanges` 校验 TTL、一次性消费 |
| `/loop` `/cron` | 空命令在输入框留下用法（`用法: /loop [间隔、时间或条件] <提问>` + `/loop `）。有参数则用户气泡是 `/loop {参数}`，模型看到 `loop_schedule_instruction`：节奏（「每 30 分钟」）→ `interval` 并 `fire_immediately: true`；钟点 / 日历（「工作日 9 点」）→ `cron`（本机时区）；单个时刻 → `at`；「X 发生时」且有命令能判断（CI 状态、网页、队列）→ `watch`（检查不花 token，优先于轮询的 interval），「只告诉我一次」加 `max_runs: 1`；「这些文件改了」→ `files`；「我说跑才跑 / 脚本里跑」→ `manual`。例行报告类加 `new_session: true`。不要当场执行提问，没有时间就问用户，不要自己编。任务属于这个会话、落盘跨重启继续跑（到点时会话关着就后台开页），比一天还勤的 7 天后自动过期。查看 / 关闭：`/tasks` Watchers（`Loop 5m` / `Cron 工作日 09:00` / `Once 11月23日 09:00` / `Watch 5m $ 命令` / `Files 路径` / `Manual`），`x` 或 `[✗]` 关闭，`p` 暂停 / 继续，`r` 立即运行 |
| `/sandbox [on\|off\|status\|graph\|export\|allow\|allow-cmd\|passthrough\|worktree\|inplace]`（`audit`） | **沙箱**，按页：不带参数是切换，`status` 只看（第一段是这一页的工作区：根、原地 / 工作树、当前目录）。`worktree` 把这一页换进项目仓库的一棵 git 工作树（`$DOCK_HOME/worktrees/<id>/`，新分支 `dock/<id>`，从 `HEAD` 检出，改动不碰原项目；会话仍归原项目），`inplace` 回原项目（工作树和分支留着，自己 `git merge` / `git worktree remove`）；正在跑的页不让换。开着时：工具调用、命令、命令和浏览器的出网（HTTPS 解密）记进 `$DOCK_HOME/audit/`（和聊天记录分开、带哈希链）；`[[sandbox.rules]]` 按出网目的地 / 命令放行、询问、阻断（默认放行）；权限档位照旧。`graph` 看链路图（会话 → 工具 → 程序 → 主机），`graph` / `status` 把这个会话之前几次运行（Dock 重启前）记的也接上；`export` 导出这一次运行的自包含 HTML 报告和原始记录；`allow <域名通配>` / `allow-cmd <命令通配>` 这次任务临时放行（关掉沙箱就作废）。`passthrough` 看不解密的主机（客户端不信 Dock 根证书），`passthrough clear [主机]` 清掉。`[sandbox] confine = true` 时命令另在系统沙箱里跑、不弹权限框（只能写工作区等，读不到密钥；`network = "proxy"` 只能经审计代理出网）。默认关，`[sandbox] enabled` 让新开的页默认开；开关跟着会话记进 `meta.json`，重开会话还是那个状态。见 [docs/SANDBOX.md](docs/SANDBOX.md)、[docs/AUDIT.md](docs/AUDIT.md) |
| `/goal` | 输入框留下用法（`用法: /goal <目标>` + `/goal `），不会清空。再发送即为目标 |
| `/goal <目标>` | 开目标；用户气泡是目标文本；`goal_instruction` 走历史尾部 `<system-reminder>`（不改系统提示）。模型只回一句文本时不会结束目标：注入隐藏 continuation（Grok `Goal NOT complete`），继续采样直到 `update_goal(completed)` / 暂停 / 取消。整轮结束后若目标仍在进行，再塞一条隐藏 GoalSummary 开下一轮。模型也可用 `update_goal(objective)` 自己开目标 |
| `/goal status\|edit\|pause\|resume\|clear` | 打开目标 overlay / 暂停 / 继续 / 清除 |
| `/goal budget [2h\|90m\|300\|off]` | 给当前目标设上限（时长或请求次数），`off` 取消，空参数看已用多少。默认不限；到了就暂停。目标连续几次续跑都没动手（空转）也会自动暂停，原因写在目标进展里 |
| `/tasks` | Grok 分组 pane：Workflows → Subagents → Tasks → Watchers。子代理行显示当前模式名册的角色名（如守望下的「岑」而不是 `Cen`）。Enter / 点击子代理或后台任务打开 **Grok 同款全屏边框**（子代理：工具卡折叠循环 + 框底输入 `send_message`）。Esc 从全屏回到本列表。子代理第一轮结束后显示 **idle**（不是 done）；idle 不算 running。能停的行右端有 `[✗]`，选中按 `x` 或点它即可——与主界面任务条同一条 `kill_task_target`：Watchers 里的 loop 是关闭排程（`scheduler_delete` / `cron.cancel`），Workflows 里在跑的 run 是取消本次运行并收掉它的子代理（`Workflows::stop`），**Tasks（Job）** 走 `Jobs::kill`，**Subagents** 走 `Subagents::kill`（不只 Watchers/Workflows） |
| `/dashboard`（别名 `/overview`，或点右上角 `[Agents]`） | **会话面板**：同屏观察并**驱动**多个会话。不是 `/resume` 的换皮——`/resume` 是「挑一个历史会话恢复到当前页」，一次性选择器；这里是长期待着的工作面。画成**占满整屏的独立面板**（抬头行 + `+ 新会话` 动作行 + 分组列表 + peek 面板 + 底部快捷键条），不套边框：边框会让它读起来像弹出来的一张表。行只有会话——开着的分页（`"tabs"`）与跨 cwd 的磁盘会话（`"roster"`），子代理归 `/tasks`；已开着的那条不会在「历史」里重复（按 `Sessions::live_session_id()` 去重），`/btw` 旁问页不列。三组：**进行中** / **空闲** / **历史**，右上角汇总 `◇ N 空闲 · M 进行中`（只数在场的，不数历史）。<br><br>**两个焦点，Tab 切**。焦点在**列表**：↑↓ 选行（打字进搜索，认标题 / 摘要 / cwd，抬头计数跟着过滤走），`Enter` 抬头折叠该组、分页行切过去、历史行开成新的一页（当前页留着），`x` 删除选中的历史会话，`Ctrl+n` 开新会话，`Esc` 关闭。焦点在 **peek 输入框**：打字进输入框，`Enter` 把消息**发给选中的那个会话**——不切页、不离开面板，所以能盯着三个会话轮流派活（走那一页自己的 `"session.port"` `SessionRef::submit`）。焦点在输入框时 ↑↓ 仍然换选中行，于是「换目标 → 打字 → 回车」不用来回 Tab。底部快捷键条跟着焦点变。<br><br>peek 面板显示选中会话的对话尾巴，**两种来源走同一套 `child_transcript` 渲染**——画出来和正常对话一模一样（用户气泡、思考行、markdown、工具卡、配色全在），不是灰字摘要。开着的分页读它自己的 `"sessions"`（实时）；历史会话走 `Roster::transcript`（按 id 读一份，只缓存最近一个：同一选中项每帧命中缓存，换选中项才重读，那是人手速度）。抬头右上角标时距。peek 占屏高约**四成**（下限 10 行、上限 24 行），并始终给列表留 5 行；挤不出下限就整块让掉。滚轮落在列表上只移动选中行，到顶和到底都停下，不绕回另一头；落在 peek 对话上只滚这段对话，到顶停下，不会带着列表一起走。换选中行时 peek 回到该会话的尾巴。历史会话还没有自己的分页，输入框提示「Enter 开成一页后再派活」——它没有活着的循环。Enter 把它装进一张新的常驻页（自己的会话、循环和输入框）并切过去，当前页不动；已经开着的再按一次只是切到那一页。历史会话**只有在当前页工作区的项目下才开得了页**（`Sessions::adopt_archived` 只认 `load_cwd(这页归档的项目目录)`，工作区里 `/cd` 到子目录不影响），别的项目的行尾标「其它目录」，Enter 提示先 `/cd` 过去 |
| `/workflow` / `/workflow runs` | Grok `Workflow Runs` overlay。Enter 开选中 run 的详情页：左栏阶段（脚本 `meta.phases`，带完成计数），右栏该阶段的子代理行 + 各自最新一条发给父级的消息。`↑↓` 换阶段、`x` 停这条 run、`esc` 回列表。没有 pause/resume（要 journal 持久化，尚未实现） |
| `/workflow <name> [参数]` | 立刻用 `workflow` 工具按注册名启动（不经模型）。参数：纯文本 → `args.query`/`args.objective`；以 `{` 开头 → 原始 JSON。可选 `--agent-budget N`（真正生效：耗尽时 run 以 `BudgetExceeded` 收尾）。`pause`/`resume`/`save` 仍打开 overlay |
| `/workflow stop <name\|run_id>` | 取消一次在跑的 run 并收掉它的子代理。显示名与 run id 都认，活跃的优先；不带参数仍打开 overlay |
| `/code-review [范围或关注点]` | 内置工作流：一个审查员找范围并通读一份代码改动（默认未提交改动，否则当前分支相对默认分支），一个核实员逐条核对后按严重程度出报告。参数文字当范围 / 关注点，如 `/code-review HEAD~3..HEAD`、`/code-review #42`（审 GitHub PR）、`/code-review 重点看鉴权`；开头或结尾写 `快速`（如 `/code-review 快速 #42`）只审不核实 |
| `/deep-research <查询>` | 内置 Rhai 工作流 extra（`kind: tool` → `workflow`，`source.type=name`）。其它已发现工作流同样登记成 `/<name>`。不可盖命令表里的命令；与技能撞名时技能 extra 优先 |
| `/<工作流名> [参数]` | 项目 `.dock/workflows/<name>.rhai`、用户 `~/.dock/workflows/<name>.rhai`（以及 `~/.dock/bundled/workflows/`）里 `meta.name` 与文件名一致的脚本。不能覆盖内置 `deep-research` / `code-review` |
| `/mcps` | Grok 分组 pane：标题「MCP 服务器」、分组「本地 (N)」、徽章 `[就绪]` / `[需认证]` / `[不可用]` / `[已禁用]`、右侧 `(本地)`。Space 开关当前服务器或工具（写入 `config.toml`：`[mcp_servers.<name>].enabled` 与 `[disabled_mcp_tools.<server>]`），并立刻从 `"tools"` 注销/追加注册（MCP 不进 sampler 工具表，走 `search_tool` / `use_tool`；不重写系统提示；目录变化用工具名 `<system-reminder>`，第一次全量、之后只发新增 / 移除）。**打开 pane 就重读一遍 `config.toml` 并与已连服务器对账**（静默，没变化不提示），`Ctrl+R` 手动重载：新增 / 删除 / 改命令行 / 改 `enabled` / 改 `[disabled_mcp_tools.*]` 都不用重启 dock，模型在会话里自己写的 MCP 配置按一下就生效，目录变化仍走工具名 `<system-reminder>` 告诉模型（只列名字，不写描述）。**配置没变且连着的服务器不重连**——重连 stdio 会杀掉子进程，连带丢掉它自己的会话状态（cua-driver 的浏览器）；上次连不上的每次重载都会重试，所以改完命令行重载即自愈。`Ctrl+R` 走 Ctrl 分支，搜索框里照样能打 `r`。`i` 对 HTTP 服务器打开浏览器 OAuth（PKCE，token 写 `~/.dock/mcp_credentials.json`，不是 grok.com 登录）；Enter 展开/收起工具（`N 个工具` / `N 个工具（M 个已启用）`）；Esc 关闭。stdio 或 Streamable HTTP。工具表跟 `tools/list` 翻页和 `tools/list_changed`；HTTP 跟 GET SSE，session 404 会重新握手 |
| `/lsp` | 探测 PATH 上的语言服务器（十几种语言，见 [docs/tools/lsp.md](docs/tools/lsp.md)），按工作区标记（含子目录，跳过 `node_modules` / `target`）把缺的写入 `.dock/lsp.json`，不覆盖已有条目。Notice 显示保留 / 添加 / 跳过。不写也能用：改到或查到对应的文件时自动认、自动起，写进文件是为了改选项。空命令或 `/lsp setup` 写项目配置；`/lsp status` 只看不写；`/lsp user` 把 PATH 上有的默认服务器写入 `~/.dock/lsp.json`（不要求工作区标记）。输入 `/lsp ` 后 Tab / Enter 补全 `status` / `setup` / `user`（`/lsp s` 可滤到 status）。浏览器 companion 拒绝（请在 Dock 终端用） |
| `/browser` | 额外命令（薄驾驶舱）：内置浏览器 MCP 的状态，见下 |
| `/computer` | 额外命令（薄驾驶舱，Cordis/TUI）：本机 **cua-driver** 状态机 —— `mcp-client 未挂载` / `未安装` / `缺授权` / `已禁用` / `未连上` / `已连接`，外加最近审批提示；**不**嵌真桌面。**引导键**：`i` 装 / 重装 driver（走官方 `https://cua.ai/driver/install.sh`），`p` 在 macOS 跑 `cua-driver permissions grant` 要辅助功能 + 屏幕录制，`Ctrl+R` 重新探测本机并重载 MCP 配置，`↑/↓` 滚动，`Esc` 关闭。`i` / `p` 都是**两步**：先进确认态列出要执行的每一步，`Enter` 才真的跑（`Esc` 只取消确认、不关窗）；进度一行行显示在驾驶舱里，装完自动重探 + MCP 重载，不用重启 dock。底栏 hint 随状态变（`i:install` / `i:reinstall` / `p:grant` 仅在可用时出现）。装好 driver 后**不用写 `config.toml`**：Dock 自己发现 `PATH` / `~/.local/bin` / macOS `.app`，并注入内置 `[mcp_servers.cua-driver]`；`DOCK_CUA_DRIVER=<绝对路径>` 指定、`=off` 关掉。桌面键鼠走 MCP 公名 `mcp_cua-driver__*`（`search_tool` / `use_tool`），**全部**与 bash 同级 permissions。细节见 [TOOLS.md](TOOLS.md)「Computer / CUA」与 [config.toml.example](config.toml.example)。勿与 Dock 浏览器 `mcp_browser__*` 混淆 |
| `/cordis`（`plugins`） | Notice「Cordis 插件」：插件目录（项目 `.dock/plugins/<id>/` 覆盖用户 `~/.dock/plugins/<id>/`）与各自状态、最近的错误。Esc 关闭。改了文件让模型用 `cordis_plugin reload` 重载 |
| `/preset`（`presets` `agent` `agents`） | 打开 Agent 预设名册。定义全是 YAML 目录：内置 < `~/.dock/presets/<id>/agent.yml` < 项目 `.dock/presets/<id>/agent.yml`（后写覆盖；仍可读旧 `<id>.yml`）。**加一个目录就是一个 Agent**，不必改代码。子代理写在 `agents/<type>.yml`（人设 + 工具允许名单）。**`n` 新建 / `d` 复制默认写当前工作区** `.dock/presets/<id>/`（有项目层时 origin 为项目）；改内置模式仍写 `~/.dock/presets/` 覆盖。新建人设默认写 `.dock/presets/<当前模式>/agents/`。`task` 工具 description 注入工作区相对路径 `.dock/presets` 与 `.dock/presets/<模式>/agents`（空名册也会注入，不用绝对 `{cwd}`）；只有用户明确要求保存到全局才写 `~/.dock/presets/`。省略 `tools` = 当前已注册全部工具；`[]` = 空；列表 = 允许名单（Dock 工具名）。`replace_prompt: true` 时 `persona` 整份替换系统提示。手写 `agents/<type>.yml` 后，`task` 校验、`/preset` 和下一采样步的 `task` enum / role hint 都会重读；本轮要立刻出现在 enum 里时用 `task`（`reload_roster: true`），不必新开会话。新建模式写完后用 `/preset` 应用该 id（`reload_roster` 不切模式）。名册列出子代理 id；`n` 新建、`d` 复制、`a` 应用、`x` 删除（内置不能删；删覆盖则恢复内置）。**会话已经对话过之后再换预设**，不重拼系统提示和工具表（那样前缀缓存全丢），而是冻结上一次发出的请求头、把新预设的人设和可用工具以 `Preset overlay` 提醒追加在历史后面；新预设工具集外的调用照样在执行时被挡；下次压缩时并回系统提示（见 docs/SUBAGENT-FORK.md 2.1）。名册与写路径**只**通过 `task` 工具的 description 发给模型，系统提示里不再另写一份。**预设按页**：每个常驻分页各持一份，开页时抄当前页的当前预设，之后一页切换不影响别的页。**Master 和目录绑定**：不绑项目的会话（`$DOCK_HOME/chats/*`）只用 `master`，项目里的会话不能应用 `master`（`a` / 打开编辑时报错） |
| `/history` | 搜索提示词历史 |
| `/copy [N] [file]` | 把上一条回复复制到剪贴板或文件 |
| `/find` | 搜索对话 |
| `/usage`（`cost`） | 本会话用量 overlay（用量 tab）：输入拆成命中 / 写入 / 未命中三段并画成 bar，加每轮命中率 sparkline、上一轮明细、未命中来源（主循环 / 子代理 / 压缩，只有真有子代理 / 压缩时才出现）、输出 / 思考 / 调用次数 / API 耗时。费用来源三态：上游带 `cost_in_usd_ticks`（目前只有 xAI）显示 `$X`；否则按 `[model.<id>.pricing]` 本地估算，显示 `约 $X（按 config 单价估算）`；都没有则「未上报」（**不是免费**）。**Tab** 切到占用。浏览器 companion 拿到的是同一份数据的文本版。**没有** grok.com 账号额度、`/usage manage` |
| `/context` | 打开占用 overlay：菱形条按系统提示 / 消息 / 推理开销 / 空闲拆分，下面列出工具定义、**技能**、工作流、**工程规约**、**记忆**、MCP、本地按需。点「系统提示」按段展开（基座 / 人设；Cordis 写法在技能 `cordis-plugin-development`，技能 / 工作流目录与子代理名册走消息里的 `<system-reminder>`）。工作区规约不在系统提示里——它单列一行 **「工程规约」**，明细写「`AGENTS.md` · 已计入消息」，数是**实际注入的那一份**（文件刚改过、还没重注时与磁盘当前内容并不相等）。长期记忆（`[memory] enabled` 时）同样走消息流：单列一行 **「记忆」**，明细写「`MEMORY.md` · 已计入消息」（开着但本会话还没注入时写「待轮次注入消息」）；点开按全局 / 工作区列出 `MEMORY.md` 路径，下面是实际注入的原文。**工具定义只含模型可见项**（`search_tool` / `use_tool` 等）。MCP extras 与按需工具（`register_deferred` 的本地工具、动态插件经 `host.register_tool` 注册的工具）**不计入** `used`，分别归「MCP 服务器」「本地按需」；点开只看目录。`search_tool` 返回的 schema 记在消息历史里直到压缩；消息明细在有搜索时多一行 **「按需发现」**（`N 次 search_tool`，已含在「工具结果」里，单列出来是为了让重复搜索的代价可见）。技能 / 工作流目录走消息提醒：图例单独占一行（标「已计入消息」），不把同一段再加进 `used`；本会话还没注入时写「待轮次注入消息」。点顶栏右上角「上下文」同样打开。点分类行或色块看该类明细；「技能」「工作流」的明细是可点清单（行尾 ` ›`），再点一行看单项：来源、路径、token 估算、说明，以及 `SKILL.md` / `.rhai` 全文。Esc 或左上角 `‹` 逐层返回（单项 → 清单 → 总览 → 关闭）。**Tab** 切到用量。占用 live-lookup `"context"` |
| `/tree` | 列出当前会话所在的会话树：从根往下，分出来的会话缩进挂在来源下面，每个分支写怎么分出来的（模型分出 / 分出 / 工作流 / 插件起的 / 升格 · 带上下文 / 空白 · 第 N 轮），当前这一个标「← 当前」。跨目录读落盘名册；还没落盘的会话没有来源也没有分支。GUI 侧栏按同一份来源排成树 |
| `/compact [说明]` | 压缩旧对话为摘要发给模型（Grok 同款 structured `<summary>` 九段）。滚动区保留原对话，末尾加一行灰的「✓ 上下文已压缩」（Grok pager 是 SessionEvent，不擦 scrollback；进展见下）。可选说明并进摘要。上下文达到窗口 **85%** 时自动压缩；失败或压完仍超阈值则等到下一条用户消息再自动。手动 `/compact` 不受此限制。摘要调用**不带工具表**（摘要本来就不许调工具，带着白付几千 token）。压缩后的模型历史只有**首条用户消息 + 最后一条用户消息 + 摘要**——**一条 assistant 轮次都不留**（推理也随之不再占窗口），也**不含**「已压缩上下文。」那条合成消息（它只进滚动区）。这两点是有意的：推理是上下文占用的大头，而自动压缩正好发生在工具循环里，留着那段等于没压；至于「请求带 `tools` 时之前每轮的 `reasoning_content` 必须回传」（DeepSeek thinking 模式，缺了报 `The reasoning_text in the thinking mode must be passed back`），那条约束只对**请求里还在的** assistant 消息成立，整段丢掉之后不存在缺推理的旧轮次，不会触发。为此摘要请求**保留工具结果的前 8KB、最多最近 40 条**（原先整个丢掉；放不进窗口的 70% 就减半，上游报上下文超限时下一次再减半），并带上**工具调用的实参**（每条前 2KB）——prompt 要求「列出跑过哪些工具及其实参」，不给实参摘要模型只能编。工具结果以 `SystemReminder` 承载而非 `User`：三条 wire 都按「第 i 个 `User`」取图片槽，冒充用户消息会把后面真实用户消息的图顶歪。摘要 prompt 也明说「继承者拿不到任何工具输出、要写清哪些工具已经跑过」，否则模型会照着摘要把刚跑过的 `read_file` / `grep` 重调一遍。摘要生成完还有一道收紧检查：新历史不比旧的小就**判失败、历史不动**（DSH 同款，压缩要作废上游缓存，压小了才值得），状态里写 `压缩失败：摘要不比原文小（A → B token）`；这条判定不进重试，不会白烧另外两次摘要调用。摘要末尾还带一段 `<transcript_location>`，同时给出这次被摘要掉的原文（`compaction/segment_NNN.md`）和会话目录的 `chat_history.jsonl`——后者才有工具调用的确切参数与推理。指令里明写**按需查、别通读**（`grep -n` / `tail` / `offset` + `limit`），两份都可能几百 KB 到几 MB，整份读回来等于白压 |
| `/undo`（别名 `/rewind`） | 撤销上一轮**没产生模型输出**的用户消息：把它从会话日志里摘掉并还原回输入框（含图片）。闸与 cancel-rewind 同一条（`Sessions::rewind_inflight_user`）——最后一条 `User` 之后只要有非空 `text` / `reasoning` / `tool_calls` 就拒绝，成功的助手回合撤不掉；只有 `LlmOutput.error`（请求失败）、PreStep、Notice **不算**输出，所以provider 报错那一轮可以直接撤了重发，不必 `/new`。输入框为空、没有排队、当前没在生成时，**空闲 Esc** 走同一条路（撤不动就沉默，不闪提示）；`/undo` 撤不动会闪一条说明。底栏在可撤时显示 `Esc:undo`（判定与实际行为同一个谓词 `Sessions::has_undoable_send`，不克隆会话日志） |
| `/flush` | 把本会话要点写入 `$DOCK_HOME/memory/.../observations/`（需 `[memory] enabled` / `DOCK_MEMORY=1`）。压缩前达门槛时也会自动 flush；只写 memory，不写 compaction 段 |
| `/dream` | 手动整理工作区和全局收件箱的观察 → 各自的 topics（LLM；没有观察的范围跳过，见 [memory](docs/tools/memory.md)） |
| `/memory` | 双栏浏览 memory（左列表 / 右 markdown 预览；`/` 过滤；`t` 会话开关；`DOCK_MEMORY=0` 仍强制关） |
| `/remember` / `/remember <note>` | 无参留下用法；有参写一条 global observation |
| `/theme` `/t` | 切换配色 |
| `/timestamps` | 开关滚动区时间戳 |
| `/effort` | 设置推理强度（桌面端滑杆同源，见下）。**菜单来自当前模型的 `[model.<id>].reasoning_efforts`**，不写才列通用四档（low / medium / high / xhigh），写 `[]` 表示会推理但不接受档位参数（菜单空着、永不发 effort）——各家认识的档位不一样，列死一份会让人选到上游不认的值。不选就用 `reasoning_effort`，那个也没写就不发这个参数（上游默认）。`reasoning = false` 的模型这一项与 `/think` 都置灰，菜单只给一条说明、回车不会填进输入框 |
| `/export [path]` | 把对话导出到文件 |
| `/cd` | 切换**当前这一页**的工作目录：相对路径按这页的 cwd 展开，之后这页的工具、状态栏、`@` 补全、`/lsp` 都按新目录走；别的页与进程 cwd 不动，从这页开出的新分页继承它。cwd 只是这一页**沙箱工作区**里的当前目录（[docs/SANDBOX.md](docs/SANDBOX.md)「隔离：工作区」）：目标在工作区里时，会话归档、会话面板的「这里」、项目的 `AGENTS.md`、限制模式的可写根都还是整个工作区；目标在工作区外才算换项目（flash 写 `工作区 <路径>`），还没聊过的页连归档一起换过去，聊过的那一份还记在原来的项目下。项目级 `.dock/config.toml`、skills、动态插件只认**启动目录**——目标目录里有这些时 flash 会注明「只在启动目录生效」。只在 Dock 终端生效；浏览器 companion 会拒绝 |
| `/help` | 显示斜杠命令 |
| `/skills` | 额外命令（`"slash"` extras，不是 CATALOG）：Notice 列出已发现技能的斜杠名、来源层、路径。撞名技能 `skills` 时本 overlay 优先，该技能只能用 `skill` 工具 |
| `/<技能名> [参数]` | 每个 `user-invocable` 技能登记成 extra（`kind: prompt`，发送）。用户气泡保持 `/name args`（skill 色）；`agent/pre-step` 把 SKILL.md 全文注入 `SystemReminder`（`$ARGUMENTS` / `$SKILL_DIR`），不先调 `skill` 工具。不可盖命令表里的命令（如 `/help`）。frontmatter 的 `aliases` 各再登记一条（内置 `dock-harness` 的 `/dock`），落到同一个技能。`disable-model-invocation` 的技能仍可斜杠，但不进目录 / `skill` 工具。目录 reminder **只发给主会话**，子代理要在 `agents/<type>.yml` 写 `listings: true` 才带（内置只有 `general-purpose` 打开；工作流目录同一开关）；另外 header 点名的 `skill` / `workflow` 不在当前预设 allowlist 里时整段不发（`warden` 即如此） |
| `/quit` `/exit` | 退出 |

**换会话与子代理**（`/new`、`/resume`、桌面端换线程）：
- 旧会话派的子代理跟着旧会话走：在跑的停掉、空闲的收掉。
- 它们不再出现在这一页的子代理列表里，回报和回合结束通知也不再送到这一页。
- 回到那段会话，可以按同一个 id 接着聊（从它的落盘对话接）。

`/compact` 进展（自动压缩同样）：

- 状态行：`⠧ 正在压缩上下文 · 生成摘要 · 12s`，右边 `↓` 是摘要已写的 token。
  - 「正在压缩上下文」几个字走一道光（同运行中卡片头）。
  - 阶段：整理记忆（记忆 flush 到门槛才有）→ 生成摘要 → 替换历史。
  - 重试时加 `第 2/3 次（上次摘要过短）`。
  - 手动 `/compact` 不在一轮里也显示这一行。
- 输入框下沿计时器旁标「正在压缩」。
- 完成那行：自动的写「上下文已自动压缩」，这次进程里看着压完的带 `· 182K → 21K`。
  - 重开历史只剩「✓ 上下文已压缩」，前后占用不落盘。

推理档位从哪来（终端 `/effort` 与桌面端输入框里的推理滑杆同一份）：

- 自己配的模型：`[model.<id>].reasoning_efforts`；不写是通用档位 low / medium / high / xhigh。
- 桌面端从 models.dev 目录开模型时照目录写好（DeepSeek：low / high / max）；已配的用「按目录补全推理档位」或编辑页「按目录填」。
- ChatGPT 订阅：上游 `/v1/models` 给的（如 low…max、ultra）；Grok 订阅：按 models.dev 的 xai 条目（grok-4.6 是 low…xhigh）。
- 桌面端滑杆上的「关」：自己配的模型总有；订阅模型只有档位表里有 none 才有。
- 桌面端的「默认」：模型没配 `reasoning_effort` 时单独占最左一格（不发这个参数）；配了就是那一档，画个小圈。双击滑杆回到它。
- 桌面端怎么用：鼠标停一下或按住小窗展开，拖或点；`←` `→` `Home` `End` 也行，拖到一半 `Esc` 放弃。

`/auth` 的 Grok 订阅（SuperGrok / X Premium）：

- provider id 是 `grok`：`/auth login grok`、`/auth models grok`、`/auth logout grok`。
- 登录走 device code：打开填好用户码的 xAI 授权页，提示里也报出用户码。
  - 不起回环监听，VPS / SSH 上一样用（在任何设备上打开那个地址就行）。
  - Dock 最多等 10 分钟；`/auth cancel grok` 中断。
- 登录后模型自动并入目录：`grok/<slug>`（如 `grok/grok-4.6`），推理打 `https://api.x.ai/v1/responses`。
- 凭据存 `$DOCK_HOME/credentials/grok/<账号>.json`（按 xAI 账号 id 分文件，0600）。
- `/auth logout <账号|grok>`：给 `grok` 就是 Grok 的活动账号。
- `/auth usage [grok]`：订阅额度还剩多少（本周期已用 / 剩余百分比、多久后重置）；没写 provider 就列每一家登着的。
- `DOCK_GROK_SUBSCRIPTION=off` 关掉整个通道。细节见 `docs/GROK-SUBSCRIPTION.md`。

`/browser` 细节：

- live-lookup `"browser"`：未挂载 / 未启用 / 已禁用 / 已连接 / 未连上。
- 浏览器工具在内置 MCP `browser`（`dock mcp browser`），公名 `mcp_browser__browser_*`，经 `search_tool` / `use_tool`。
- `h` 切换有头 / 无头（写 `config.toml` `[browser].headed`，默认无头）；`DOCK_BROWSER_HEADED`（任意非空）覆盖为有头。
- 已开的 Chromium 不重启；所有会话都 `browser_close` 后下次拉起才生效。
- 显示待批的 `mcp_browser__*` 调用；`mcp_browser__browser_evaluate` 与 bash 同级权限门。
- 不渲染网页。细节见 [docs/tools/browser.md](docs/tools/browser.md)。

---

## Agent 预设 YAML

层（后者覆盖前者）：crate 内置 `code` / `minimal` / `cordis` / `warden` / `master`（`presets/<id>/agent.yml` + 可选 `agents/*.yml`）→ `~/.dock/presets/<id>/` → 项目 `.dock/presets/<id>/`。仍可读旧 `<id>.yml`；同名目录优先。**预设目录名**即模式 id（`[a-z0-9][a-z0-9-]*`）。也可以用内置模式的**显示名**做目录：项目 `.dock/presets/创造/agents/review.yml` 叠到 `cordis`，`编码/` 叠到 `code`，`守望/` 叠到 `warden`。子代理文件名是 `subagent_type`（ascii 或汉字，如守望的 `甲`）。**新建模式默认写当前工作区** `.dock/presets/<id>/agent.yml`（`/preset` `n`/`d` 有项目层时落到这里；`task` description 注入 `.dock/presets` 与 `.dock/presets/<模式>/agents`，不用绝对 `{cwd}`）。**新建人设默认写** `.dock/presets/<当前模式 id>/agents/`。`/preset` 切换后下一轮 `task` description 更新模式目录后缀；`/cd` 不再改写这些路径以免打掉 prompt cache。空名册（新建模式、`minimal`）仍注入写路径。只有用户明确要求保存到全局才写 `~/.dock/presets/`。写完人设后当前会话生效（`task` 校验立刻重读；本轮 enum 用 `task` 的 `reload_roster: true` 刷新）；新建模式写完后用 `/preset` 应用该 id。改 crate 内置 `presets/` 要重新编译。`/preset` 打开时也会重读。`warden`（守望）主代理只调度，子代理见 `agents/`。

```yaml
# <repo>/.dock/presets/review/agent.yml
# 用户明确要求保存到全局时才写 ~/.dock/presets/review/agent.yml
name: 评审
description: 只读仓库
# 省略 tools = 当前进程全部已注册工具；[] = 不用工具
tools:
  - read_file
  - grep
persona: |
  只读代码，不要改文件、不要跑会改状态的命令。
replace_prompt: false
order: 10
# read_only: true   # 只读角色：给了 bash 也只放行只读命令，别的一律问用户（内置 explore / plan 就是这样）
```

子代理另放 `agents/<type>.yml`（人设 + 工具集），默认路径是项目 `.dock/presets/<当前模式 id>/agents/<type>.yml`。主代理用**唯一**的 spawn 工具 `task` 委派当前模式名册角色，`subagent_type` 为该文件名（不含 `.yml`）。发给模型的 `task` 参数带名册 `enum`（名册多出来的角色必须出现在这个 enum 里才能调）。本轮新写 `agents/<id>.yml` 后，用 `task` 的 `reload_roster: true` 刷新（不 spawn），下一采样步的 enum 才带新 id。新建模式写 `{cwd}/.dock/presets/<id>/agent.yml`（id 不能是汉字），然后 `/preset` 应用；`reload_roster` 只刷新当前模式名册。子代理默认不带技能 / 工作流 listing（`agents/<type>.yml` 的 `listings: true` 打开；打开还要求该角色的工具集里有 `skill` / `workflow`，否则那段仍不发）。`task` 只接受 prompt / description / subagent_type / run_in_background / resume_from / reload_roster——`cwd` / `isolation` / `model` 已从参数里删掉（dock 不实现）。每个子代理都是可续跑的：一轮跑完 park idle，父代理收到回合结束通知（本轮没给父级发过消息时带上该轮正文），不需要轮询。子代理不是作业：`kill_task` 只管后台命令。持续交流只有一颗 `send_message({agent_id, message})`，父子共用：父→直接子（在跑就在它下一步读到，idle 就开下一轮），子→启动它的会话（父级 id 写在子代理的初始任务里）；兄弟之间、别的分页发不了。`list_agents` 是状态源。`interrupt_agent` 停本轮；要整个撤掉在 `/tasks` 里按 `x`。用户 Stop / 新会话会取消本会话子代理。

`tools` 里写 Dock 已挂上的名字（`bash` `read_file` `cordis_plugin` …），不是 DSH 包名。未挂上的名字在画布右侧显示「未挂载」。

---

## Overlay / 快捷键 / 底栏

| 面 | 行为 |
|---|---|
| `g`（输入框空、有目标、且当前没在生成） | 打开/关闭目标 overlay，可改标题、暂停、清除 |
| 权限 overlay | 听 `permissions/pending`。标题「允许使用 <工具>？」；摘要首行最多 3 行，超出标 `…`。bash / monitor 的首行是 `$ 完整命令`，`description` 斜体另起一行（模型写的，只作补充）。要不要用项目自带的配置 / hooks / 插件（[docs/PROJECT-TRUST.md](docs/PROJECT-TRUST.md)）：要做的事全列、不截，PgUp / PgDn 或滚轮翻，四个选项一直看得见 |
| 提问 overlay | 听 `ask/pending`，和权限 overlay 同款。单选画圆点 `(○)` / `(●)`，多选画方框 `□` / `☑`。选中「其他」时下方展开**自由输入框**：跟输入栏同一套圆角边框，聚焦走 `prompt_border_active`、失焦走 `prompt_border`；**终端真实光标跟进框里**（只画反显方块的话输入法候选条会锚在旧位置，打中文整条飘走），字超出框宽时窗口右滑、光标始终可见。`←→` 在框里移光标（此时不切题）。**Esc 逐级退**：有字先清空 → 空着退出「其他」（单选把高亮退回第一项，多选取消勾选）→ 再按才拒掉整题。**Space**：单选里等于「选定」，和 Enter 一样记下答案并前进到下一题（不写 `picked`——写了会让按过空格的行都留着实心点，看着像多选）；多选里是勾选 / 取消勾选；停在「其他」上时草稿为空则勾选 / 取消，有字则照常打空格，所以勾上之后取消得掉。**`←→` 切题**：`→` 停在第一道未答的题上时，把当前高亮当答案记下再前进（`Ask::navigate` 被 `max_reachable` 夹着，否则按下去毫无反应，而抬头明写着「← → 切换」）；**最后一题上 `→` 不做事**，提交只归 Enter。`←` 只回看已答过的题，不重新作答 |
| 浏览器配对 overlay | 听 `gateway/pairing`。`/pair` 第一行开启或关闭监听；首次 Origin 请求弹出「允许浏览器连接？」；下列待批与已绑来源（Enter 批准 / `x` 拒绝或撤销） |
| MCP elicitation | 听 `mcp/elicit`。权限 / 提问 overlay 会抢前台（队列仍在）。表单逐步填：选项带「其他」、自由输入空内容闪「请输入具体内容」；可选字段留空不拦（数字类整个键不出现）；填好的值按 schema 校验（`minLength` / `minimum` / `format` / `minItems` 等），不合就闪原因。`d` 明确拒绝（decline），`Esc` 取消（cancel）。URL 模式显示完整地址 + 域名（高亮）+ 可疑警告（Punycode / 明文 http），Enter 开浏览器并**立刻**回服务器「同意」 |
| 动态插槽 `Overlay::Slot` | `"tui.slots"` 登记的 pane（复用 Notice 布局）。有视图树（`docs/PLUGIN-VIEWS.md`）就按视图画，否则画 `render()` 的纯文本。Esc 关闭；↑/↓ 滚动并把规范化键名转给 `on_key`（`esc` / `enter` / `up` / `down` / `char:x`）。有视图时可见的动作编号 `[1]`–`[9]`，按数字键就是点它，插件收到的是动作 id 而不是 `char:n`（折叠段里的不编号）。脚本 `open_slot` 或 slash `kind: slot` 打开 |
| `/hooks` | Notice：这个项目生效的 hooks 配置（Dock / Claude Code / Codex 格式）：每个文件、命令数、信任状态、警告，以及 `[hooks]` 开关怎么打开。见 `docs/HOOKS.md` |
| 插件卡片 | 插件挂在一轮回答下面的卡片（Rhai `host.card`）：终端在发卡时记一条通知（标题「插件 id · 卡片标题」），按钮只在 GUI 上点 |
| `/cordis` | Notice：插件目录与各自状态一览；有设置卡的插件另列一段「插件设置」（普通字段给当前值，密钥只说已设置 / 未设置）。`/cordis set <插件 id> <key> <值>` 改一项：值能按 JSON 解析就按 JSON（数字、`true` / `false`、`null` 清回默认），否则当文字；按插件的 schema 校验，不合法底栏闪原因；写密钥字段时这条输入不留在上箭头历史里 |
| 插件工具卡视图 | 插件给某个工具登记了卡片视图（`"tool.views"`，Rhai `host.register_tool_view` 或 `register_tool` 的 `view`）：展开那张工具卡时头照旧，正文换成插件给的视图（`docs/PLUGIN-VIEWS.md`）；插件这次回 `()` 或已卸下就照旧画原始输出 |
| 插件状态项 | `"status.items"`（Rhai `host.set_status`）与 `hud: true` 的插槽（正文第一行）画在快捷键条那一行**右侧**，只列这一页会话看到的：「● 文字」按色调上色，单项超宽截断，放不下的折成「+N」；快捷键条让出那几列。没挂状态项服务的装配退回老样子（`hud` 进快捷键条） |
| `/preset` 画布 | 左侧完整目录（当前 `"tools"`，右侧工具简介）、右侧本预设工具集。身份区列出本模式 `agents/` id。Enter 左加右删。名册 `n`/`d` 新建或复制默认写项目 `.dock/presets/<id>/`；改内置会写到 `~/.dock/presets/<id>/agent.yml` 覆盖。Esc 从画布回名册 |
| 覆盖层边框 | 右上角 `[✗]` 关窗（点它 / Esc）。**鼠标停上去提亮**（`text_primary` + 粗体，Grok close 按钮同款），移开复位灰色。浮动框（`/tasks` `/mcps` `/workflow` `/usage` `/help` `/resume` `/history` `/find` `/goal` `/settings` `/pair` 与 Notice 类）与全屏框（`/preset`、欢迎页会话 picker）共用同一支 chrome，全屏边框视图（子代理 / 后台任务）的 `[✗]` 同样跟随 |
| 欢迎页 | 空会话是 **Grok hero box**：圆角方框、左边 braille logo、右边 `Dock` + 版本 + 一句说明 + 菜单（新会话 / 恢复 / 退出）。窄窗改成框内上下叠。点击菜单行仍走原来的快捷键。 |
| prompt 底栏 | **右对齐**画在输入框底边：模型 · **当前推理协议** · **当前 Agent 预设名** · 权限（询问/智能授权/始终允许；Shift+Tab 按「询问 → 智能授权 → 始终允许」循环，设置浮层里也能选）；这一页开了 `/sandbox` 时权限后面加 `沙箱`。协议紧跟模型（该模型 `api_backends` 里声明的那条，`/protocol` 现场切；切模型会重新播种它）；没选模型（id 为空）时不写协议，那时兜底的 `dock` 不是一个端点。目标进行中或暂停加 `目标`。生成中输入框有字：`Enter:queue`（这一轮结束后单独成一轮）/ `Ctrl+Enter:steer`（**插话**：在下一个步骤边界并进正在跑的这一轮，采样和工具都不打断，前台 bash 超过 2 秒转后台让路；模型要收尾时还没送达就再采一步）。空输入且生成中、没有排队：`Esc:cancel`。空输入且有排队：排队条钉在输入框上方（`#1` 正文 `[发送]`）；`Enter:send now` **停止并发送**最早一条（停掉这一轮马上发），点 `[发送]` 发那一行；`Esc:edit` 把最新一条收回输入框改。**Esc 取消且本轮还没有模型/工具输出**时完整收回刚发送的正文和图片；约 1s 内再按 Esc 不会清空收回的草稿（Grok 双击 Esc 宽限）。有目标、输入框空、且没在生成时快捷键条加 `g:goal`。**输入框空、没排队、没在生成、且上一轮没有模型输出**时加 `Esc:undo`（见 `/undo`）。子代理发来消息续跑父会话时也算 working，期间发的消息会排队，不会被丢掉。停止（Esc / 停止并发送）时：采样切在半截的，正文留下、没执行过的工具调用丢掉；正在跑的工具给 1 秒自己收尾（bash 杀进程、带回已产出的输出），结果以「已中断。」开头并写明运行了多久、可能已部分执行；这一批里还没轮到的调用补「已中断。」，避免下一条采样 400；这一轮已有输出时末尾再记一条停止提示，模型下一条消息时知道上一轮是被有意停下的 |
| 目标状态条 | 有目标时钉在子代理头像和排队条之间（紧挨输入框上方）：标题 + `[暂停]`/`[继续]` `[修改]` `[关闭]`；第二行是进度备注和彩色扫光波。运行中随 80ms 刷新换色；暂停后冻结变灰。点标题打开 overlay，点 `[修改]` 直接改标题 |
| 任务条 | 未结束的耗时任务钉在输入框上方，**五类共用一条**：后台 bash、`monitor`、子代理、`/loop` 定时任务、workflow。一行一条：状态符（running `●` / idle 与排程中 `○`）· 描述（与 `/tasks` 同一套文案与配色，直接复用 `TaskEntry`）· 右对齐耗时 `m:ss` · 最新一行输出（宽度不够时先让位给描述与耗时）· 能停的行右端 `[✗]`（与 `/tasks` 相同，点它走 `kill_task_target`：Job / Subagent / Watcher / Workflow 均可）。最多 3 条，其余折成一行 `+N · /tasks`。**前台 bash 不进任务条**（turn status 那行已经在显示进度，每条快命令闪一下只是噪音）；任务结束即消失，结果本来就落在滚动区。点子代理行开 **Grok 同款全屏边框**：标题栏 + 子代理自己的滚动区（工具卡折叠循环与主界面相同：收起 → 截断 → 展开），框底可输入，Enter 经 `send_message`（urgent）发给该子代理（它在跑就作为插话在下一个步骤边界并进这一轮，不打断），Esc / q（输入为空时）/ [✗] 返回；点后台任务行开该任务的全屏输出；workflow / 定时任务没有单独全屏视图，点击退回 `/tasks` 整表（workflow 的阶段 + 子代理详情归 `/workflow`）。键盘一律走 `/tasks`，任务条不占键位 |
| 分页（标签栏） | 一个终端里并排跑多个会话。`Ctrl+N` 新开一页并切过去，`Alt+1..9` 直达标签上那个号的页，点标签也能切，`/tab close [页号]` 关页（第一页是主会话，关不掉）。输入 `/tab ` 会在下拉里补全子命令（`new` / `fork` / `back` / `promote` / `merge` / `close`）；打页号时下拉自动让开，直接回车提交。**只有一页时不画标签栏**；多于一页时钉在最顶上：`1● 主线 │ 3○ 读文档`——号是**稳定编号**（关掉中间一页，其它页不改号），`●` 跑着 / `○` 闲着，当前页加粗。每页各有自己的会话、轮次、agent 循环、会话 actor、滚动区、输入框、状态栏、欢迎屏，以及**目标、待办、模型、协议、权限模式、权限队列和提问队列**（各页一份，底栏和弹层只显示当前页的；另一页在等批准时标签标 `◆`）。**工具表、LLM、MCP 连接、浏览器、cua、后台任务是全局一份**，两页会真的抢同一个。MCP elicitation 盖上来源页，只在那一页弹出。同一台 MCP 服务器两页可以同时调用，各页弹各页的框。`Ctrl+F`（或 `/tab fork`）从当前页**分叉**一页：新页带着当前页的上下文快照（`model_history`，压缩后的那份），标签上标 `⑂`，并记住来源页；分叉之后两边各写各的，谁都污染不了谁。`Ctrl+B`（或 `/tab back`）把分叉页最近一条**有正文**的模型回复，按 `（来自第 N 页）` + 整段引用填进**来源页的输入框**并切过去——只填不发，改不改、发不发都还是你说了算，来源页的历史一个字没动。`Ctrl+W` 语义不变（换掉**当前页**的会话），`Ctrl+D` / `Ctrl+U` 仍是半页滚动。`Ctrl+N` 开的新页是**空白**的，上限 9 页。常驻页和主会话一样**落盘**，落在**这一页工作区的项目目录**下（工作区里 `/cd` 过的页不另起一处；`/cd` 出了工作区、还没聊过的页跟着新项目），关页、退出后都还在 `/resume` 与会话面板的历史里；从历史会话开出的那一页（`adopt_archived`）接着写回原来的会话目录。`/btw` 旁问页不落盘。`--resume` 仍只跟第一页；gateway `dock.1` 按线程（会话 id）投影每一页，浏览器 / GUI 用 `thread/open` 开的页也会出现在标签栏里（不切过去）。桌面端的「分叉会话」（侧栏右键）和对话里的「从这里分叉」走 `thread/fork`：同样开一张新的常驻页，但带的是截到那一轮为止的完整日志（不是压缩后的快照），也不切过去 |
| `/btw <问题>` | **插一嘴**：从当前页分叉出**一张只读分页**并把问题发进去，然后切过去看答案。工具只有 `read_file` / `grep` / `bash`（只读角色：只读命令直接跑，会改东西的要你批准，自动批准也不算） —— 它和主线并发跑、共用工作目录，给写工具就是制造竞态；也没有 `search_tool` / `use_tool`，插一嘴不该能去点桌面。「不打断」指的是**主线那一轮照跑**（各页各自的会话与循环），答案也**不进主线上下文**；看完 `Alt+1` 回主线。标签上用 `?` 标（分叉页是 `⑂`）。`/tab close` 关掉；`/tab promote` 把它转正 —— 拿它已经聊出来的历史开一张**全权**常驻页，旁问那一页关掉。答案走这一页自己的滚动区，markdown、工具卡、流式渲染都和主线一样 |
| `/tab merge` | 旁问页（`/btw`）的结论**写进来源页的上下文**。不带内容：旁问页在后台起草一段 ≤2000 字的结论，填进输入框成 `/tab merge <笔记>`，改好回车才写。来源页在跑就下一个步骤边界并入，闲着直接落进历史；**不开新的一轮**。来源页里画成一张默认收起的「笔记 来自侧边聊天」卡。GUI 侧边聊天的「写进主线」走同一条路（网关 `thread/aside/merge`）。来源页关掉时旁问页一起关；来源页 `Ctrl+W` / `/resume` 换过会话后不再写（笔记会进另一份会话） |
| 鼠标框选 | **在滚动区或输入框里按住左键拖动即选中，抬手即复制**（flash「已复制」），高亮留到下一次按下。全屏应用把终端的原生拖选顶掉了（alt-screen + 鼠标上报，拖动事件进的是 dock），所以这一段是 dock 自己做的；两处共用同一支高亮。**输入框这一块永远归它自己**——欢迎页、overlay 盖在上面时，框里照样能拖选（框外仍是各自的点击）。输入框里没拖动的单击只是移光标；**选中之后按删除删的是整段、打字是替换**，挪光标才算作废 |
| 输入框边框 | 有焦点时亮，没焦点时暗（空输入框在生成中会失焦，那时 Enter 不抢跑，显示 `Build anything` 占位）|
| `Ctrl+t` | 切换待办卡片折叠：未完成（默认）→ 全部 → 一行概要。列表非空时快捷键条出现 `Ctrl+t:todo`；没有列表时闪「当前没有待办列表」 |
| 待办卡片 | 钉在滚动区末尾，live-lookup `"todos"`。头行 `◆ 待办  ◆◆◇◇◇◇◇◇ 2/7`（进度条 + 已关闭/总数），点头行或 `Ctrl+t` 循环折叠。默认只列未完成项（最多 6 行，超出 `… 还有 N 项`），已完成折成 `✓ 已完成 N 项`；「全部」连已完成一起列；「概要」只留头行并把进行中的标题带上。`todo_write` 调用本身画成 `◆ 待办 写入 N 项 ✓2 ▶1 □1` 卡片，展开是本次写入的条目，不铺 JSON |
| 滚动区 | 用户气泡灰带铺满行宽（Grok `with_background`），**上下各一行同色内边距**——一句话的提问也是三行体量，不然一行高的色带在页面底上分不出来，滚起来和模型输出糊成一片；`/timestamps` 的时钟跟正文行走，不落在内边距上。带色本身也比页面底亮一档（`bg_light`，三个主题都拉开 ≥20/255，浮层与斜杠下拉共用这一层）。待办图标抄 Grok `todo_pane`（`□` `▶` `✓` `✗`），另加 `○` = 在等用户（`awaiting_user`，不算完成，留在未完成折叠里）。各类卡片：**`subagent`** 独立卡（角色名 + type id，始终折叠，点开全屏对话）；后台 bash / `monitor` 画任务卡；前台 `bash` 画 **Bash 卡**；`update_goal` → **Goal 卡**（设定 / 进展 / 完成 / 受阻）；`scheduler_*` → **Loop 卡**（设定 / 列表 / 关闭）；`search_tool` → **Search Tools** 卡（关键词 + 条数，展开是「动作  服务器」列表，不铺 JSON schema）；MCP 调用（`use_tool` 或遗留 `mcp_{server}__{tool}`）→ **Server Action** 卡（参数 kv + 输出，标题用内层 `tool_name`）。<br><br>**Bash 卡**：标题 `◆ Bash $ <命令>`，工具名粗体 + dim `$` + 命令，与 `Read` / `Glob` / `List` / `Search` / `Edit` 同构——原先只有一个 `$`，扫一眼分不出是什么卡。**相邻的多次前台 bash 合成一张**，标题 `◆ Bash N 条命令`，展开逐条列 `$ 命令` + 各自输出（空输出留「（无输出）」，读得出跑过没有）。中间夹任何别的事件就断开，合并的前提是它们视觉上本来连成一片；后台 bash 归任务卡（自带任务 id / 实时输出 / 时钟）、正在跑的调用要单独挂时钟，都不参与合并。**组内每条各自可折**：组头切整组（键 `bash-group:<首条 id>`），每条命令的 `$ 命令` 与正文归它自己的 tool call id，点它只折它——三条长输出可以只收掉一条。这是 grok 的形态（每条 execute 各是一个带 `DisplayMode` 的块），只是外观收进一张卡；每条缺省继承组的折叠态，单独点过才有自己的值。<br><br>**共用外壳**（`scrollback/card.rs`）：正文缩进 2 列（与 `◆ ` 等宽，左边缘和标题文字对齐）、换行宽度同一常量、截断脚注统一成「`… 还有 N 行`／`N 项`／`N 个文件`」、标题行末钉折叠符（`›` 收起 / `⌄` 还有更多 / `⌃` 全展开），**整张卡可点**，不只折叠头那行。打开覆盖层的卡片（子代理 / 后台任务）不折叠，写「（点击查看）」。<br><br>运行中的卡片**头行扫光**：高光带拖尾从左扫到右，把文字染成该卡状态色（工具青、思考紫），扫完停一拍再来，行尾右对齐实时耗时。扫光与耗时都在 **paint 期**画，不进布局缓存——卡片正文不含任何会自己变的内容，否则长跑 bash / 子代理干活时父会话不追加事件，烤进去的动画会直接冻住 |
| bash 卡 | 有 `description`：标题是 `描述 · 程序`（程序名取主命令，如 `find`、`cargo test`，跳过 `cd … &&`）；展开后完整命令是正文第一行。合并卡每条是 `描述  程序`，程序名对成一列。没描述照旧 `Bash $ 命令` |
| 顶栏 | 右上角 `上下文 {used} / {window} │ {协议}`（Grok `context_bar` 同款形态）：数字是**至多 4 字符**的紧凑计数（`121K` / `1.0M`，进位到头改用整数形，`9960` → `10K` 而不是 5 字符的 `10.0K`），颜色**按占用率在断点间渐变**（正常文本色 → accent_user → warning → accent_error，50/65/75/85/95 五个断点线性插值）——原先是 70/85 两档硬跳，而 85% 正好是自动压缩阈值，跳过去时已经没有预告余地了。**鼠标停上去**数字原地换成进度条 + `42.0%`；两种形态等宽（数字串先右补到 6 列），所以扫过去不会横跳、命中区也不会错位。末尾还有一个 `[Agents]` chip（Grok 同位置是 `[Dashboard]`），点开**会话面板** `/dashboard`；它有自己的命中区，压在右段最右端，判定时优先于占用率那段（否则点 chip 会连带把 `/context` 也开出来）。flash 期间不画 chip、命中区也清掉。前一段是当前窗口占用（和自动压缩判定同一个数：上游报过用量就以上一次的 prompt + completion 为锚点、之后追加的按估算补；没报时按系统提示 + 消息 + 模型可见工具定义 + 图片 + 推理估算，见 `docs/tools/compact.md`），MCP extras 与按需本地工具不进采样工具表，也不计入占用；后一段是**当前推理协议**——该模型 `api_backends` 里声明的那几条之一，`/protocol` 现场切，切换时的 flash 过后也一直挂着（没选模型时不显示）。点击打开占用 overlay，再点分类看明细。不是 `/usage` 的会话累计账本 |

---

## `/usage` 数据

抄 Grok `UsageLedger` + `session_usage_block_text`，不接 `x.ai/billing`。

- 只把 SSE **官方** `usage` 折进账本（`prompt_tokens_details.cached_tokens`，缺省再认 `prompt_cache_hit_tokens` / `cache_read_input_tokens`；思考认 `completion_tokens_details.reasoning_tokens`）。开转前的本地估算只更新顶栏占用，不入账（Grok fail-closed：缺费用 ≠ 免费）。
- **缓存写在哪**：`chat_completions` / `responses` 靠上游自动前缀缓存；`messages` 必须显式打断点，由 `http/messages.rs` 的 `apply_cache_breakpoints`（抄 Grok）在 system 尾 + 对话 tip + 上一轮收尾处各打一个，第四个槽留给网关。`[model.<id>].prompt_cache = false` 可关（自建代理不认 `cache_control` 时）。
- **缓存占比** = 缓存命中 / 完整输入（Grok：`cached_prompt_tokens` 是 `prompt_tokens` 的子集，不要相减）。会话累计用总量相除，不是各轮百分比再平均。超过 100% 钳到 100%；输入为 0 显示 `-`。格式抄 Grok `/context` 的 `percent_of_window`（不足 10% 一位小数，否则整数）。
- **输入拆三段**：命中 / 写入 / 未命中，互不相交且加起来等于完整输入（`messages` 的 `input_tokens` 本不含前两项，解析时已加回）。overlay 里画成一条按 token 比例分段的 bar，分段靠字形（`█` 命中 / `▓` 写入 / `░` 未命中）而不只靠颜色，单色终端与截图里照样读得出。非零段至少占一格——四舍五入到 0 会让「有一小段白付了全价」从图上消失。写入为 0 不占图例行（`chat_completions` / `responses` 根本不报它，画一行 0 会被误读成缓存没生效）。
- **每轮走势**：账本留最近 40 次主循环调用，overlay 画成 sparkline（`▁`–`█`，旧 → 新）。刻度固定 0–100%，**不**按样本自适应——自适应会把一串都在 90% 上下的调用画成大起大落。只有一次调用不画。用途：命中率低时区分「这一轮新内容本来就多」和「前缀被改写了整段重算」（压缩、系统提示或工具表变化），只看 **上一轮** 一个数分不出来。
- **走势的横轴是「有输入的主循环调用」**，不是「模型调用」。三处口径不同：子代理走 `record_subagent`、压缩走旁路 `record_side_call`，两者都折进 `model_calls` 但不进 `recent_calls`；`input_tokens == 0` 的调用也不占格子（没有命中率可言）。所以 sparkline 旁边报的是**实际画出来的格数**，`模型调用` 一行在有子代理 / 压缩时拆成 `总数（主循环 N · 子代理 M · 压缩 K）`——不写明就会被读成走势少画了一格。压缩是单次命中率掉格最大的事件，且它之后那一轮必然全量重算；以前它既不记账也不占格，`/usage` 里一个 token 都看不见。
- **窄窗口裁最旧的**：数据旧 → 新排列，交给渲染层在右边截断等于丢掉刚发生的那几次，正好是最该看的。宽度不够时 `hit_rate_trend` 自己丢队首。
- 主循环每次 `finish_llm` 记一笔；子代理 isolate 结束时 `record_subagent` 折进父会话，不增加 `numTurns`；压缩走旁路 `record_side_call`，花钱但既不增加 `numTurns` 也不占走势格子（它不是用户的一轮）。
- **费用**：`CallCost` 三态 `Reported | Estimated | Unknown`，上游优先。`[model.<id>.pricing]` 是 USD / 百万 token 的四价位（input 指**未命中**、cache_read、cache_write 省略回落 input、output），按 `/usage` 的同一套分段计价，存 tick（1 USD = 1e10）避免浮点累积。**不内置厂商价格表**：价格变动频繁，过期单价会静默给出错误金额，和内置模型目录当初被删是同一个理由。估算值一律带「约」并注明来源，混合会话显示「部分上报 · 部分估算」——估算不含分时折扣（DeepSeek off-peak 半价），不能当账单读。四个价位全 0 / 负数 = 没配价，不拿 $0 冒充免费。
- `/new` / `clear` / `/resume` 清零账本。

---

## 仍比 Grok 薄（CLI 面）

- `/goal`：模型可用 `update_goal(objective)` 自己开目标；continuation 已接上（内循环 + 整轮结束后隐藏 GoalSummary）。尚未自动 spawn Grok 的 `goal plan writer` / classifier / strategist
- 一轮采样没有步数上限（同 Grok 默认）；连着几步原样重复同一个工具调用时先提醒模型，还不改就停下，滚动区留一条错误色的 `◆ 已停下` + 说明（Grok 是静默结束）。没有 `--max-turns` / `max_turns`
- **LLM 请求失败**：滚动区画一条错误色的 `◆ 请求失败` + 详情。循环自己停下这一轮（连续 3 次只给推理、原样重复同一个调用）也走 `LlmOutput::error`，但 `stopped_by_loop` 为真，标题换成 `◆ 已停下`，不让人误以为是网络或上游出了问题。详情存在 `LlmOutput::error` 而**不是** `text` 里——三条 wire builder（messages / responses / chat）都以 `text` 非空或有 tool_call 为门槛，所以失败详情**不会被回放给模型**，也不会每轮重复付它的 token；但它跟着会话落盘，`/resume` 之后仍看得见上次为什么断的。**三条 wire 的流内错误也走这里**：provider 在 SSE 中途发的错误事件（messages 的 `{"type":"error"}`、responses 的 `error` / `response.failed`、chat/completions 的 `{"error":{…}}`）都只进 `error`。chat/completions 那条原先把解不成 chunk 的帧**无条件丢弃**，于是这一轮完全空白地收场——没有文本也没有报错，界面上像是应用坏了；现在认得出错误信封就记下来，认不出才丢。详情会走一遍错误的 `source()` 链（reqwest 的 `Display` 只印 `error sending request for url (…)` 这层壳，真正的 `connection reset by peer` / `dns error` / `certificate verify failed` 在链里），并带上分类前缀（`[连接失败]` / `[超时]` / `[传输]`）。HTTP 状态码错误另带 `request-id`（依次试 `request-id` / `x-request-id` / `cf-ray` / `x-amzn-requestid`）——**传输层失败没有响应，也就没有 request-id**，别在那种错误里找
- **重试**：传输层失败（连接重置 / DNS / TLS / 连接超时）与 HTTP 503 都重试，最多 3 次、800ms 线性递增，期间可被 Stop 取消。请求拼错（builder 错误）不重试。LLM 的 `reqwest::Client` 是**进程级共用**的（连接池复用，避免每次请求重做 DNS+TCP+TLS 握手），开始打字时先把连接建好（`prewarm_page`，闲置 90 秒的连接会被丢掉），只设 20s `connect_timeout`、**不设整体 timeout**（响应是 SSE 长流，全局超时会把正常的长回答拦腰砍断）
- 提问 overlay：有 Other，自由输入比 Grok pager 简单
- `/usage`：占用 + 用量两 tab；无 grok.com 账号额度条、无 Session info
- `/compact`：Grok full-replace 一轮（structured 九段摘要 + 85% 自动；只换发给模型的历史，滚动区不擦）。无 two-pass / segments / `updates.jsonl` 旁路；模型前缀落 `compact.json`
