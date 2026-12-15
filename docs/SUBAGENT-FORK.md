# 子代理与会话分叉：设计稿

> **状态**：设计稿，待定稿后分阶段实现（见第 10 节）。
> **范围**：子代理怎么出生（派发 / fork）、出生后归谁（子代理 / 独立会话）、来源怎么记（血缘）、
> 谁来决定、放在哪一层；以及 Harness 与 Orchestration 的分界、内部 goal 与插件 goal 的区分。

---

## 1. 一句话

**`task` 是委派出去的一份活；fork 只是这份活的子代理怎么出生的一种方式。**
底层只有一个原语：用一份初始状态起一个新的 agent 循环。区别全在这份状态怎么拼、出生后归谁。

---

## 2. 三个维度

| 维度 | 取值 | 含义 |
|---|---|---|
| **身份** `agent` | `self` / `<预设角色>` | 沿用主代理自己（同一份系统提示、工具表、模型），还是换一个角色（换法见 2.1） |
| **上下文** `context` | `fork` / `empty` | 带上主会话到此刻的完整历史，还是空白起步（只有任务） |
| **归属** `owner` | 子代理 / 独立会话 | 结果交回、跟着父会话停；还是平级的新会话、不交回 |

身份 × 上下文：

| | `empty`（空白 + 任务） | `fork`（完整历史 + 任务） |
|---|---|---|
| **换角色** | ① 现在的 `task` 派发（新系统提示，从头计价） | ② **fork + 预设叠加**（见 2.1）：前缀不动，新预设的说明追加在后面 |
| **`self`** | ③ fork 空上下文 | ④ fork 完整上下文 |

为什么以 `self` 为主：请求前缀是 系统提示 → 工具 schema → 历史。
- ④ 整个前缀命中缓存，只有最后那句任务是新的；
- ③ 系统提示 + 工具 schema 命中（Dock 里常有一两万 token），**比 ① 便宜**；
- ① 系统提示不同，从第一个 token 起不中缓存。

① 保留给**必须整个换掉**的场合：换模型、完全不同的人设 / 工具集（工作流里的专职审查员、便宜小模型批量干活）。
**内置预设默认仍是 ①**（兼容现有行为）；提示词里推荐「接着现有理解往下干的活用 fork」。

### 2.1 fork + 预设叠加：换角色但不破坏缓存

换预设不一定要换系统提示。把新预设的信息**以「新系统提示」的形式追加在历史后面**，前缀（原系统提示、
工具 schema、历史）一个字节不动：

```
[原系统提示][原工具 schema][主会话历史…] + [预设叠加：你现在按「审查员」工作——人设 / 规则 / 技能 / 可用工具清单] + [任务]
```

- 一个会话可以 fork 自己、同时换成更合适的预设接着干，缓存照样命中；
- **同一会话中途换预设（`/preset`）也改成叠加**：不重建前缀，追加一段叠加说明；多次切换后叠加段变长，
  **下次压缩时把当前预设正式写回系统提示、清掉叠加段**（压缩本来就会让缓存失效，顺手并回不额外花钱）。

叠加能带的和带不了的：

| 预设里的 | 叠加时怎么处理 |
|---|---|
| 人设、规则、开场说明、技能 | 写进叠加段（文本） |
| 工具**收窄**（只读、白名单） | 工具 schema 不动，**权限门按叠加后的预设拒绝**不允许的工具 |
| 工具**扩展**（父会话没有的工具） | 走已有的按需工具加载（追加在后面），不改前面的工具表；装不上就报错说明 |
| **换模型 / 推理档位** | 叠加做不到（一换模型缓存就没了）：退回 ①，或者报错让调用方选 |
| 子代理名单、团队 | 叠加段里写明；派孙子仍受深度上限约束 |

叠加段放在**系统级提醒**里（和现在的 system-reminder 同一类），模型按「最新的系统指示优先」理解；
预设里的硬约束（工具权限）不靠模型自觉，靠权限门。

---

## 3. 子代理还是独立会话

| | 子代理 | 独立会话 |
|---|---|---|
| 归属 | 从属于主会话这一轮的工作 | 和主会话平级 |
| 结果 | 必须**交回**，主代理拿着继续 | 不交回；用户在它的页面里直接推进 |
| 主代理 | 等（或稍后收）结论 | 不等，分完各干各的 |
| 生命周期 | 跟着主会话：主会话被停它也停，任务完就收 | 自己的：可长期存在、关掉、再恢复 |
| 界面 | 主会话里的子代理卡片（侧栏默认收起） | 侧栏里正经的会话页 |
| 权限 | 共用主会话的审批队列，档位可单独设 | fork 时复制一份档位，自己的队列 |
| 预算 | 计入主会话这一轮，受深度 / 并发 / 熔断约束 | 自己的账本 |

两者共用同一个原语，只差「归属」：
- 子代理：`owner = 父会话`；
- 独立会话：`owner = null`，**来源照记**（第 4 节）。

**升格**：子代理可以单向变成独立会话（清掉 `owner`，来源不动）。反过来不行。

---

## 4. 血缘：照 git 的思路，三种关系分开记

### 4.1 来源（provenance）：出生时写一次，永不修改，所有会话都有

```yaml
lineage:
  parent: <父会话 id>          # 根会话没有
  root: <整棵树的根会话 id>       # 按树分组用
  at: { events: <父会话第几条显示事件之后>, turn: <第几条用户消息，从 0 数> }   # 分叉点
  context: fork | empty
  agent: self | <预设角色>
  by: model | user | workflow   # 谁发起的
  task: <工具调用 id / 工作流 run id>  # 模型或工作流派的才有
  time: <创建时间，unix 毫秒>
```

### 4.2 主从（ownership）：可以变，决定生命周期和结果去向

```yaml
owner: <父会话 id> | null
promoted: { time, by: user | model }   # 升格过才有
```

### 4.3 回流（merge）：像 merge commit，两边都留记录

- 子会话记 `merges: [{ session, events, time, kind: result | note }]`；
- 父会话那边**不另写**：由子会话的 `merges` 反查（P1 的做法，避免往父会话日志里加新的事件类型）。

子代理交回结果、侧边聊天把结论写成笔记卡带回主线，都算回流。

### 4.4 规则

- **来源不可改，不会成环**：父会话一定先存在。
- **每个会话属于一棵树**：只有根会话没有 `parent`；用户新开对话 = 新树的根。
- **删除不级联到独立会话**：删父会话时，归它管的子代理跟着归档；独立会话保留，来源显示「已删除」
  （像删了分支，commit 的 parent 指针还在）。
- **老会话**：没有这些字段，按「根会话、来源未知」处理，不迁移。

---

## 5. 谁来决定

| 谁 | 管什么 |
|---|---|
| **模型** | 每次派活选 `context` / `agent`（只有它知道这活需不需要它脑子里的东西） |
| **程序（Dock）** | 守不变式，必要时改写或拒绝（下面列的） |
| **预设 / 用户** | 允许哪些组合、默认哪种；独立会话和升格要用户确认 |

**程序守的不变式：**
1. **fork 不改前缀**：`agent: self` 时系统提示、工具 schema、模型、推理档位和父会话**逐字节一致**。
   - 系统提示**复用父会话最近一次请求实际发出的那一份**，不重新渲染（时间、cwd 这类动态段会让重渲染的结果不一样）；
   - 子代理的身份说明和任务放在**最后一条用户消息**里，不动前缀；
   - **能力收窄走权限门，不删工具**：只读子代理照样看得见 `write_file`，权限门对它一律拒绝
     （已有「只读子代理改东西直接拒」）。
2. **② 走预设叠加**（2.1）：预设要换模型 / 推理档位时叠加做不到，退回 ① 并在结果里说明。
3. **接近压缩阈值（12-09 改定）**：分出前**不替它压缩、也不退为 `empty`**，照常带着整段对话 fork；子代理到了自动压缩的门槛
   （和主会话同一把尺）就**自己压缩**。窗口跟父会话的走（第一步之前就判得了）；摘要请求带冻结的系统提示，系统提示和
   历史前缀还是父会话那一份，前缀缓存照样命中；压缩后冻结的请求头和角色叠加一起并回（2.1）。
4. **深度 / 并发 / 预算**：嵌套深度**做成可配置（预设 `subagents.max_depth`），默认 1**；**不做绝对止损（12-09 改定）**：步数、用时、token 任一项过了预设 `subagents.checkin` 的间隔，只在下一步前追加一条系统提醒（当前三项的值），要它有进展先汇报、没做完先简短汇报再接着推进、做完把剩下的补上；之后每再过一个间隔再提醒，不停它。
5. **工作流脚本**里写死的派发按脚本走，不交给模型选。

**独立会话的确认**：模型提议 fork 成独立会话（或升格）时过权限门（`ask`，自动批准不算数），
用户点头才分；用户自己在界面上分不用再问。插件经 `host.session_start` 起的也不问：插件是装上时
（项目插件首次加载点头时）就信任了的代码，信任边界在安装，不在每次调用。

不变式 1 对独立会话同样成立：`detach` / `host.session_start` 的 fork 冻结来源最近一次发出的请求头、
锁住抄来的历史前缀（`detach::open_independent`），和 fork 出来的子代理同一种造法。

---

## 6. 工具接口

对外仍是一个 `task` 工具，向后兼容（实现时没有另加 `agent`：`self` 直接进 `subagent_type` 的 enum，schema 改动最小）：

```jsonc
{
  "prompt": "要做什么",
  "description": "三五个字的标题",
  "subagent_type": "self",      // self | <预设角色>（enum 第一项是 self）
  "context": "fork",            // 新：fork | empty；角色 + fork 时走预设叠加（2.1）
  "detach": false,              // 新：true = 分成独立会话（要用户确认，见 5）
  "run_in_background": true,
  "team": null
}
```

默认值（可在预设里改）：
- 不写 `agent`：沿用现在的默认角色（兼容）；预设可以把默认改成 `self`。
- `agent: self` 时不写 `context`：`fork`；
- `detach` 默认 `false`。

预设 YAML 新增：

```yaml
subagents:
  allow: [dispatch, fork, fork_empty]   # 允许的出生方式，缺省全部
  default: dispatch                     # 不写 agent 时用哪种
  detach: ask                           # ask | never：模型能不能提议分成独立会话
  max_depth: 1                          # 嵌套深度上限，默认 1（子代理不能再派 / fork）
  checkin: { steps: 30, minutes: 10, tokens: 1000000 }   # 到点提醒汇报（不止损），0 = 关
```

升格入口：GUI 子代理卡片上的「转为独立会话」；模型也能提议升格（控制面里加一个动作），**过权限门由用户确认**。

---

## 7. 分层与实现

### 7.1 放在哪：按「谁驱动」分

**判断标准**：模型在 agent 循环里调工具决定的 → **Harness**；程序 / 用户 / 事件在循环外、跨会话驱动的 →
**Orchestration**（外部控制层）。

| 东西 | 谁驱动 | 归属 |
|---|---|---|
| `task` 工具、fork / 派发、子代理生命周期（收结果、取消、组员互发） | 模型 | Harness |
| `spawn` 原语、血缘记录 | 两层共用 | Harness，对外暴露 `SpawnPort` |
| 循环内护栏：原地打转检测、子代理到点提醒汇报 | 程序（循环内） | Harness |
| 内部 `/goal`（见第 8 节） | 程序（单会话） | Harness，**先不动** |
| 工作流宿主、跨会话排队 / 并发 / 预算、外部派单、会话树监管 | 程序 / 外部 | Orchestration |
| 定时任务与触发（`dock-triggers`） | 事件 | Orchestration |
| 插件 goal、平台流程（见第 8 节） | 程序（Rhai 策略） | Orchestration |

**Orchestration 是多会话控制面，提供机制，策略用 Rhai 写**：

- 机制（`dock-orchestration` 里的 crate）：起会话（调 `SpawnPort`）、给某个会话发消息、列出 / 停掉一棵会话树、
  排队与预算、触发器。
- 策略（Rhai）：多 agent 的确定性流程写成**工作流脚本**；常驻、事件驱动的控制逻辑写成**插件**。内置的随 Dock 分发，
  接入方 / 用户自己写的从项目 / 用户目录加载。
- 依赖单向：Orchestration → Harness（`SpawnPort`），Harness 不知道 Orchestration。

Harness 对外只暴露一个接口：

```rust
pub struct SpawnSeed {
    pub identity: Identity,          // Self_ | Preset(String)
    pub context: Seed,               // Fork { through: TurnId } | Empty
    pub task: String,                // 作为最后一条用户消息
    pub owner: Option<SessionId>,    // Some = 子代理，None = 独立会话
    pub lineage: Lineage,            // 第 4.1 节，spine 原样落盘
}

pub trait SpawnPort {
    fn spawn(&self, parent: &Context, seed: SpawnSeed) -> Result<SpawnedHandle, SpawnError>;
    fn promote(&self, child: &SessionId) -> Result<(), SpawnError>;
}
```

### 7.2 fork 怎么造

1. 取父会话**送给模型的那份历史**（`model_history`，含压缩摘要），截到 `through`；
2. 取父会话最近一次请求**实际发出的系统提示**（需要在 sampler 那里留一份）；
3. 工具表、模型、推理档位、能力档位照抄父会话；收窄走权限门（第 5 节第 1 条）；
4. 追加一条用户消息：分支身份说明 + 任务 + 交回方式（子代理）/ 不交回（独立会话）；
5. 子代理落盘在父会话目录下的 `subagents/<id>/`（同现在）；独立会话落盘到正常的会话目录，写 `lineage`。

`thread/fork`（GUI 侧边聊天）改走同一个 `spawn`（`by: user`、`detach: true`），补上来源。

### 7.3 落盘格式（`meta.json`，需确认）

新增可选字段：`lineage`（会话的 `meta.json`、子代理的 `subagent.json`）；子代理另有 `owner`、`merges`；
`promoted` 等 P3 再加。字段名都是单个单词，snake_case / camelCase 写出来一样。老会话没有，按根会话处理。
子代理目录里的 `meta.json` 同样写这几项（现在只在父会话任务表里记了 parent）。

### 7.4 工作区：默认共用，策略交给内置 Rhai 插件

**已定**：fork 出来的子代理 / 独立会话**默认都在当前工作区**干活。怎么防止多个 agent 改同一个文件，
**不写死在应用里**，交给一个**内置 Rhai 插件**（策略），Harness 只提供机制：

- 机制（Harness）：`spawn` 出生前过 `session/spawn` waterfall，插件能读到出生方式、父会话、
  工作区，回「隔离不隔离」和一段系统提醒；建 / 收 worktree 由 Harness 照决定去做（复用沙箱的 worktree 模式）。
- 内置策略插件（默认挂上，用户可关、可换成自己写的）：
  - **git 项目**：在临时目录给子会话建一个 worktree，子会话在里面改，不和别的 agent 抢同一个文件；
    结束 / 升格 / 合回时按规则收尾；
  - **非 git 项目**：不隔离，往子会话的系统提醒里写明「你和别的 agent 共用这个目录，改之前先看最新内容」；
  - 只读的子代理（探索、审查）不建 worktree。

**已定（12-09）**：
- **谁建 worktree**：git 项目里，**会写文件的子代理**（`self` fork、能写的角色）**和独立会话**建；只读角色（探索、审查）不建。
- **没提交的改动带过去**：用 `git stash create` 拍下父会话工作区当前的改动，在 worktree 里应用（不动父会话的工作区）；
  fork 出来的子代理看到的和父会话一致。
- **不自动合回**：子代理结束时把 worktree 里的改动提交到一个分支，结果里带上分支名和 diff 摘要，由主代理（或用户）决定合不合。
- **清理**：没改动、或分支已经合进父会话 → 删 worktree；还有没合的分支就留着，在结果里说明。独立会话的 worktree 跟着会话删除。

**实现（P3c）**：

- **`session/spawn`**（`dock_spine::spawn_plan`，载荷 `SpawnPlan`）：子代理在角色解析完之后、独立会话在开页之前跑一遍。
  事实：`kind`（`subagent` / `independent`）、`parent`、`identity`、`agent`、`context`、`read_only`、`cwd`、`git`；
  决定：`isolate`、`reminder`。没有监听者 = 共用当前目录、不提醒。复活 / `resume_from` 接着聊的不再问。
- **建树**（`spawn_plan::isolate` → `dock_sandbox::space::create_isolated`）：从父会话**此刻所在的那棵树**建
  （父会话自己在工作树里就从那棵建），放在 `$DOCK_HOME/worktrees/<agent id 或 session>-<随机>/`，
  分支 `dock/<同名>`；没提交的改动和没跟踪的文件提交成**基线提交**。新 agent 的工作区 / 当前目录钉到树里，
  提醒里写明树、分支、路径对应关系、别改原目录。建不出来不拦着它起：共用目录，提醒里说清楚。
- **报告**：子代理每一轮结束把树里的改动提交进分支，结果（和回合结束通知）后面追加 `[worktree]` 一段：
  分支、树、`git diff --stat`、合回命令 `git -C <父目录> diff <基线> <分支> | git -C <父目录> apply --3way`。
- **收尾**（`settle_isolated`）：子代理收掉时（`ChildStore::dispose`）、独立会话删掉时（`persist::remove`，
  按来源里的 `base` 和 `meta.json` 的工作区认）——没改动，或改动已经在父目录里（补丁能从父目录反向打回去），
  删树（分支没提交的一并删）；还有没合的改动留着。升格时子代理的树交给新会话，基线记进来源。
- **来源** `Lineage.base`：隔离出来的会话 / 升格接过树的会话记基线提交（dock.1 `lineage.base`）。
- **内置插件来源**：编译期嵌入，启动时物化到 `$DOCK_HOME/bundled/plugins/<id>/`（`source.rhai` 跟着二进制重写，
  `plugin.toml` 只在没有时写，停用留得住），按用户级信任、不问；`plugin_roots()` 里排第一，
  同 id 的用户级（`~/.dock/plugins/<id>/`）/ 项目级盖住它。开发时 `DOCK_BUNDLED_DIR` 指向源码目录，
  同名 `source.rhai` 以那个目录为准（见 `docs/DEVELOPMENT.md`）。
- **内置策略 `workspace`**：只读 → 不表态；git → `isolate: true`；非 git 能写 → 提醒共用目录。
  想换策略：同名插件盖住，或设置里停用。
- Dock 退出时（TUI / serve / serve --remote 都走 `main` 末尾）`Subagents::settle_worktrees` 把还挂着的树一起收尾，留下的分支打到 stderr。
- 已知缺口：`/sandbox` 列不出这些树；进程被强杀（不走正常退出）时不收。

### 7.5 dock.1 投影

- `thread/list`、`thread/read` 带 `lineage` / `owner`；
- 新事件：`thread/forked`（分叉出一个会话 / 子代理）、`thread/promoted`、`thread/merged`；
- 老客户端忽略未知字段，不受影响。

---

## 8. 内部 goal 与插件 goal

两者不是一回事，**分开设计、分开实现**：

| | 内部 goal | 插件 goal |
|---|---|---|
| 是什么 | Dock 自带的 `/goal`：让当前会话朝一个目标持续推进（检查进度、续一轮、到预算停） | 接入方用 Rhai 自定义的目标流程 |
| 层 | Harness（spine `tools/goal`） | Orchestration（Rhai 插件，策略） |
| 范围 | 单个会话 | 可以跨会话（`followup_to`）、按平台自己的规则 |
| 界面 | 专门的 GoalBar / 目标栏（读 `"goal"` 服务） | 通用插件界面：状态项、卡片、插件视图（`dock.view.1`） |
| 现状 | **先不动** | 新增：给 Dock 接入的平台用 |

**场景**：Dock 接入某个平台（工单、CI、审批流……），平台有自己的流程，例如「工单进入处理中 → 起会话按
工单描述干活 → 每轮后把进展回写工单 → 平台验收通过才算完成，否则带着验收意见续跑」。这套「什么算完成、
何时续跑、结果写到哪」是平台的规则，不该写进 Dock 核心，用 Rhai 插件自定义。

Rhai 插件宿主已有的能力够用：

| 要做的 | 已有 |
|---|---|
| 命令 / 工具（启动目标、模型汇报进度与完成） | `register_slash`、`register_tool` |
| 每轮结束判断要不要续 | `on("turn_end", …)` |
| 续跑 / 叫醒 / 驱动别的会话 | `followup`、`followup_to(会话, …)` |
| 定时检查 | `every`、`after` |
| 进度展示 | `set_status`、`card` / `update_card`、`register_slot` |
| 状态落盘 | `save` / `load` |
| 判断是否真完成 | `llm`、`call_tool` |
| 平台对接 | `http`（Rhai HTTP 内置）、`secret` |

**已定**：
- **互斥**：一个会话同一时间只能有一个 goal（内部 `/goal` 或某个插件 goal）。启动时另一个在跑就拒绝并说明，
  续跑来源唯一，不会一轮叠两条续跑指令。
- **先验证、不做真实接入**：写一个**测试用的 Rhai goal 插件**（假模型 + 假平台），验证 Rhai 插件能不能完整
  控制一个 goal 的流程：开始 → 每轮后判断 → 续跑（带意见）→ 判定完成 / 失败 → 收尾，包括跨会话驱动
  （`followup_to`）和落盘恢复。插件只放在测试里，不随 Dock 分发，不做 dock.1 协议和界面。
  验证中发现插件 API 缺的能力，再补进 Rhai 宿主。
- **多会话原语对所有插件开放**（项目插件本来就要首次加载点头）。

---

## 9. 界面

- **侧栏按树**：主线 + 从某一轮分出去的枝（类 git graph），子代理默认收起；
- **来源链接**：子会话顶部「分自〈父会话〉· 第 N 轮」，点了跳到那一轮；
- **分叉点标记**：父会话对话流在分叉那一轮标「从这里分出了 N 个」，回流的那一轮标「收到 X 的结果」；
- **子代理卡片**：显示出生方式（fork / 空白 / 角色），加「转为独立会话」；
- TUI：`/tree` 列出当前会话所在的树（跨目录读落盘名册，标当前、写每个分支怎么分出来的）。

---

## 10. 分阶段

| 阶段 | 内容 | 层 | 依赖 |
|---|---|---|---|
| P1 ✅ | **血缘落盘**：`meta.json` / `subagent.json` 加 `lineage`，子代理另有 `owner` / `merges`；现有子代理和 `thread/fork` 补记来源；dock.1 投影 | Harness | 无 |
| P2 ✅ | **fork**：复用父会话实际发出的请求头、复制历史、锁前缀、权限门收窄、预设叠加（2.1）；`task` 的 `self` / `context`；前缀一致的回归测试。**`SpawnPort` 接口留到 P5 和多会话原语一起抽**（现在只有 `task` 一个调用方） | Harness | P1 |
| P2b ✅ | **中途换预设走叠加**：冻结上一次发出的请求头、追加 `Preset overlay`；新预设工具集外照样执行时挡；压缩时并回（`replace_compacted` 清掉冻结与叠加）。限制：新预设有、旧工具表里没有的工具，模型在并回前看不到 | Harness | P2 |
| P3a ✅ | **独立会话**：`task` 的 `detach`（只对 self，过权限门）分出平级新会话、记来源、送第一条任务；`/tab fork` 补记来源 | Harness | P2 |
| P3b ✅ | **升格**：`task` 的 `promote`（过权限门）/ 网关 `subagent/promote`；来源加 `from` / `promoted`，子代理记 `promoted_to`、owner 清掉；角色叠加 | Harness | P3a |
| P3c ✅ | **工作区策略**：`session/spawn` waterfall + **内置 Rhai 插件来源**（随 Dock 分发、不用首次确认，像内置技能）+ 内置工作区策略插件（git 建临时 worktree、非 git 提醒） | Harness（机制）+ 内置 Rhai（策略） | P3a |
| P4 | **护栏**：✅ 子代理到点提醒汇报（`subagents.checkin`，不止损，`tools/task/checkin.rs`）；✅ 嵌套深度可配置（`subagents.max_depth`）；✅ fork 后子代理自己到门槛压缩（不在分出前压、不退 empty） | Harness | P2 |
| P5 | ✅ **多会话原语**（现在在 `dock-orchestrator` + Rhai `host.session_*`）：起会话（`by: plugin`）、发消息（排队不打断）、列 / 停会话树（按来源连）、并发上限排队；预算只报 token 不管。`SpawnPort` 先是共用函数 `detach::open_independent`（`task` 的 detach 和原语都走它），P7 拆 crate 时再抽成接口。**工作流接入未做**（引擎按日志回放，有副作用的调用要先进日志） | Orchestration | P1、P2 |
| P6 | ✅ **插件 goal 验证**：测试插件 `dock-cli/tests/fixtures/platform-goal/source.rhai` **只挂 agent 循环自己的环节**（`agent/step-start` 提醒目标、`agent/turn-end` 问平台验收、没过把意见交回循环同一轮里续跑、过了 / 到上限放行收尾），不碰内置 `/goal` 的实现；状态 `host.save` 落盘，重启插件接着管。互斥：`"goal"` 加外部占用（`host.goal_claim` / `goal_release`，插件停了自动放开），占着时内置 `/goal` 和网关起目标都拒绝；补的 API 缺口：`goal_claim` / `goal_release`、`session_list` 带 `identity` | Orchestration | P5 |
| P7 | ✅（第一步）**拆 `dock-orchestrator`**：多会话原语搬进 `dock-orchestration/dock-orchestrator`（插件 crate，`check-layers` 名单加上、spine 不得依赖它），Rhai 绑定经 spine 新加的宿主扩展点 `"rhaiExtensions"` 登记，`dock-cli` 组装时挂。**工作流宿主和 `install_app` 还在 spine**：spine 的压缩 / 上下文占用 / inspect / task 并发配置直接调工作流，要先改成 named service 接口再搬 | Orchestration | P5 |
| P8 | ✅ **界面**（`dock-gui` + TUI `/tree`）：侧栏项目 / 最近按来源成树（`dock/lineage.ts`，分出的缩进挂在来源下）；会话头下「分自〈父会话〉· 怎么分的」，点了打开来源并滚到那一轮（`store.openSession(id, turn)`）；父会话在分出的那一轮下标「从这里分出了 N 个会话」；子代理卡 / 并行组标出生方式（带上下文 / 空白），`self` 显示「分支」；子代理面板和整页上「转为独立会话」（`subagent/promote`），转过的给链接；矢量工作台（现 Spatial Workspace）的来源线和子代理一排（#363）。回流标记没另做：子代理结果本来就作为 `task` 卡出现在那一轮 | 接入 | P1 起可并行 |

每阶段一个（或几个）PR；P2 要拿真实会话量一次 fork 前后的缓存命中（`DOCK_CACHE_DEBUG`）。

---

## 11. 待定

1. ~~默认出生方式~~：**已定**，内置预设默认 `dispatch`；fork 换预设走预设叠加（2.1）。
2. ~~嵌套深度~~：**已定**，可配置，默认 1。
3. ~~独立会话的工作区~~：**已定**，默认当前工作区；git 项目由内置 Rhai 插件在临时目录建 worktree，非 git 靠系统提醒（7.4）。
4. ~~压缩阈值~~：**已定**，分出前不压，子代理自己到门槛压缩（第 5 节第 3 条）。
5. ~~升格入口~~：**已定**，界面 + 模型可提议（要用户确认）。
6. ~~内部 / 插件 goal 并存~~：**已定**，互斥。
7. ~~插件 goal 的投影~~：**已定**，先只做测试用插件验证流程，不做协议和界面。
8. ~~多会话原语给谁用~~：**已定**，所有插件都能用。
9. ~~中途换预设也走叠加吗~~：**已定**，改成叠加，压缩时并回系统提示（2.1）。
