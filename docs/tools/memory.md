# Memory

跨会话本地记忆。默认关闭。

## 启用

```toml
# ~/.dock/config.toml
[memory]
enabled = true
```

或 `DOCK_MEMORY=1`（`DOCK_MEMORY=0` 强制关，进程级；会话内 `t` 无法再打开）。

## 落盘

```
$DOCK_HOME/memory/
  search.sqlite
  global/{topics,observations/_inbox,archive}/ + MEMORY.md + memory_state.sqlite
  workspace-<slug>/{topics,observations/_inbox,archive}/ + MEMORY.md + memory_state.sqlite
```

`workspace-<slug>`：优先 git `origin` 的 `org/repo` + blake3 短哈希，否则 cwd 路径哈希。

每个 scope 根目录的 `MEMORY.md` 是生成的精简索引（标题 + 相对路径摘要），在 `/remember`、`/flush`、`/dream` 与 `ensure_layout` 后刷新。工具与模型只读；`memory_get` / `/memory` 可展示。
内容没变时不重写文件。

旧版扁平 `~/.dock/memory` / `.dock/memory` **只读兼容**，不再双写。

## 注入：消息流里的 reminder，不进系统提示

记忆开启时，自带 Rhai 插件 `memory`（`dynamic_runner/builtin/memory/source.rhai`）读视图 `host.view("memory")`，在 `agent/step-start` 排一条前导条目（order 7，排在工程规约之后、待办之前，`refresh: changed`）；正文由 `tool-memory` 渲染：路径说明 + 各 scope 的 `MEMORY.md` 正文（超长截断；缺失则仅路径提示）包进 `<system-reminder>`，开头固定是 `<system-reminder>\n# 长期记忆`。关闭时不注入。放置与 `AGENTS.md` 相同（`preamble` 条目）：会话还没向模型发过请求时排在第一条用户消息**之前**，新会话的请求头逐字节相同、跨会话命中前缀缓存；之后的注入追加在尾部。

**只追加、不原地改写，而且只发变了的部分**（自带插件 `memory` 的策略）：

- 历史里还没有完整的一份（新会话、压缩吃掉了）：发完整的一份。
- 有了：拿模型看得到的历史里「最近一份完整的 + 之后的增量」还原出模型眼里的索引，和现在的比，只发**新增 / 删掉的条目**（`# 长期记忆 · 索引更新`，按范围列「删掉：」「新增：」；改过的条目算先删后加，顺序变了不算）。没变就不发。
- 说明、路径这些外框变了（换了工作区、某个范围第一次有了笔记或观察）：再发完整的一份。

还原只看模型看得到的历史（`host.history`，`kind: "reminder"`、前缀 `<system-reminder>\n# 长期记忆`），压缩、`/resume`、撤回之后跟着变，插件自己不记状态。`/context` 的「记忆」一行算的是最近那份完整的；之后的增量算在消息里。它原来是系统提示里唯一随工作区（workspace scope）和每次 `MEMORY.md` 重新生成而变的一段，搬走后系统提示前缀不再因此作废。`MEMORY.md` 由会话内容沉淀而来，注入前与 `AGENTS.md` 走同一套中和：内容里的 `<system-reminder>` 变体会被转义，不能提前闭合或伪造提醒框架。

`/context` 里「记忆」单列一行（`MEMORY.md · 已计入消息`；开着但本会话还没注入时写「待轮次注入消息」），点开可看全局 / 工作区的 `MEMORY.md` 路径与实际注入的原文。

## 斜杠

| 命令 | 作用 |
|---|---|
| `/flush` | LLM 摘要当前会话 → workspace `observations/_inbox/`（见下「flush 看什么」） |
| `/dream` | 手动整理工作区和全局收件箱的观察 → 各自的 `topics/`（见下「dream 怎么写主题」） |
| `/memory` | 双栏浏览器：左文件列表（global/workspace），右 markdown 预览（`dock_markdown`）。窄屏单栏；`↑↓`/`Enter` 选择；`/` 过滤文件名；`Esc` 关闭；可选 `t` 会话开关记忆 |
| `/remember` | 无参数：输入框留下用法；有参数：写一条 global observation |

压缩前若达到 flush 门槛会自动 `/flush`（失败不影响 compact）。compact 段仍写 `sessions/.../compaction/`。

### 自动沉淀

**默认关**：会在后台调模型、花钱。`[memory] auto_deposit = true` 打开（桌面端：设置 › 记忆 › 自动沉淀）。
手动 `/flush` `/dream`、压缩前的 flush 不受它管。

打开后，一页（主代理）的一轮跑完后在后台：

- **flush**：自上次 flush 以来新增的对话（按 flush 会看的算，工具输出截短后）够 2 万字，就 flush 一次，只送新增的那段。
  - 手动 `/flush`、压缩前的 flush 也算 flush 过；同一段会话不叠着 flush。
  - 进度推到实际送出的那段的末尾：flush 跑着时开始的下一轮下次还会送。
  - 恢复出来的会话第一次只从最近一条用户消息所在的那一轮算（以前的部分可能早就 flush 过）。
  - 撤回截短了日志时进度自己对得上：进度点之前几条的指纹变了，就从这一轮重新算。
  - 失败后 10 分钟内不再自动 flush 这段会话。
- **dream**：某个范围收件箱攒够 `[memory.dream] min_sessions` 篇（默认 5），且距上次整理过了 `min_hours` 小时（默认 24，从没整理过不看这条），就整理它。
  - 时间和「谁在整理」的认领记在这个范围的 `memory_state.sqlite`：多个 Dock 进程共用记忆目录时只有一个去整理；认领 15 分钟过期，释放时只删自己的那份。
  - 手动 `/dream` 也抢同一个认领（别的 Dock 正在整理的范围跳过并说明），也记时间。
  - 自动整理失败后 30 分钟内不再试这个范围。
- 都走 flush / dream 的同一条路：用 `flush_model`（建议配便宜模型；没配用这一页的模型），花费记进 `/usage`，不写进对话，失败只记日志。
- 子代理、`/btw` 旁问页不单独沉淀：子代理的结论回到父页的对话里，旁问页种的是父页的快照。
- `[memory.flush] enabled = false` / `[memory.dream] enabled = false` 分别关掉。

## 工具

- `memory_search` — FTS5；若 `[memory.embedding]` 已配置则查询侧 embed + hybrid；搜索前若 file watcher dirty 则 `sync_dirty_paths`。写入后 soft-fail `embed_missing_chunks`
  - 打分：全文分是相对最好那条的 BM25 比值（最好的是 1），门槛 0.35 只去掉明显的尾巴；全文本身要求每个词都出现在同一篇笔记里（不要求在同一块；中文词拆成的二元组仍要在同一块）。
  - 只搜全局 + 当前工作区。检索库是所有项目共用的，按路径前缀筛，别的项目的工作区笔记搜不到。
  - 每个进程第一次搜某个范围时先对一遍盘：补进没进过库的笔记（Dock 没开时写的、在别的项目里建的库），
    清掉不该在库里的条目（归档、`MEMORY.md`、文件已不在的）。之后靠文件监听增量同步。
  - 文件监听只把主题 / 观察同步进库；`archive/`、`MEMORY.md` 的变化不进库（遗忘的笔记不会被搜回来）。
  - 文件监听在单独的线程上起，不拖插件加载和 `/memory` 打开记忆（macOS 上要等 `fseventsd`，机器忙时好几秒）。
    监听起好之前检索对过盘的（期间切过项目的每个都算），起好后的第一次检索把它们再对一遍：补上中间的改动，删掉 / 归档的清出库。
  - 检索结果里文件已经不在的（Dock 没开时删的、监听漏了的）当场从库里删掉、不回。
- `memory_get` — 只读全局 + 当前工作区下的 `.md`（拒绝 sqlite/二进制）；体量上限 256KiB
  - 别的项目的工作区笔记不给读。旧版平铺在记忆根目录下的笔记、项目内 `.dock/memory` 照旧只读兼容。
  - 这两种旧版笔记只能用 `memory_get` 读，**不进检索**（`memory_search` 搜不到）；要检索就挪进 `topics/`。
  - `path` 除了 `memory_search` 给的绝对路径，也认笔记引用，见下「笔记之间的链接」。

### 写笔记的权限

agent 写记忆就用 `write_file` / `search_replace`，没有单独的写记忆工具。

- 智能授权档：记忆开着时，写全局 / 当前工作区直接放在 `topics/`、`observations/_inbox/` 下的 `.md` 直接放行（「记忆笔记」）。
  - 按真实路径判断，取路径的方式和写文件工具完全一样：同样的参数名和别名（`target_file` / `file_path` / `path`，跳过空串），
    相对路径按这一页的工作目录解，`~` 不展开（工具也不展开）；`..`、符号链接解开，记忆目录里指向外面的链接不算。
  - 别的项目的记忆目录、嵌套目录、非 `.md` 不放行，照普通写文件问人（智能档里是「写项目目录外」）。
- 询问档照旧每次问；始终允许档照旧不问。
- `MEMORY.md`、`archive/`、数据库和记忆根目录下的文件由 Dock 维护：写它们在 `tools/pre-execute` 直接拒（中文说明，不弹窗），记忆关着也拒。
- 局限：`bash` 重定向写进记忆目录管不到，照 `bash` 的权限门走。
- 实现：`dock_memory::access::write_target`（分类）、spine `tools/memory` 的 `write_target` / `is_note_write` 与 `tool-memory` 插件里的写保护。

### flush 看什么

- 对话：用户的话、模型回复和工具调用，从最近往前取，总量不超过 12 万字；每条工具输出截到 2000 字，
  每条用户消息 / 模型回复截到 8000 字，超过 2000 字的工具调用参数换成合法 JSON 的占位。
  开头落在一条工具结果上时跳过它（它的调用没带上）。
- 已有记忆索引：全局 + 当前工作区的 `MEMORY.md` 附在系统提示末尾，用来链过去、不重复记。
- 模型：`[memory.flush] flush_model` 配了且模型目录里有就用它；没配或目录里没有用这一页的模型。dream 也用它。
- 旁路调用：不写进对话；花的钱记进这一页的旁路账（`/usage` 看得见）。
- 单独成篇的：提示词教模型把试过不行的路（`kind: negative` + `anchor`）、认领（`kind: claim`，有人正在做的事；
  计划、下一步、决定、规则都不算）、替代索引里旧笔记的（`supersedes`）各写成一节 `## 一句话结论`，
  节开头一段 frontmatter（同下「笔记的类型」），带一句 `description`。
  - 模型不知道 Dock 给这些节起的文件名，在别处提到时按标题链（`[[一句话结论]]`），链接按标题解析得到。
  - Dock 把这些节各写成一篇观察：标题当一级标题，文件名取标题（`flush-login-injection-….md`）；剩下的照旧一篇。
  - 同一秒写好几篇时文件名加序号，不覆盖（以前同一秒的第二次 flush 会把第一次覆盖掉）。
  - 几篇都备好、量过大小才写：有一篇超过 64 KiB 就一篇都不写，这次 flush 算失败，不留半截。
  - 拆节时代码块里的 `## ` 不算标题（围栏按 CommonMark：同种字符、不短于开头才收尾）。
  - 结果说「已写入 N 篇」并列出路径；只写了一篇时还是「已写入 <路径>」。

### dream 怎么写主题

- 工作区、全局各整理一次；没有观察的范围跳过（只有主题时不送去重写）。
- 已有主题按最近改过的先给，**只整篇给**，占输入的一半为限；放不下的不截半截，标题（没有标题行的用文件名）列给模型并标明「不要写同标题的节」。
  写回时这些没看全的主题受保护：同标题的节另起文件名，不覆盖。
- 用过的观察移进这个范围的 `archive/`；放不下的观察留到下一次。

- 按标题认已有主题（文件第一行 `# 标题`，不分大小写）：认得出就更新那个文件，文件名不必是标题的 slug。
- 认不出就按标题起文件名；和已有文件（别的标题）或同一批别的节重名时加序号（`chatgpt-2.md`），不覆盖。
- 覆盖已有主题前，旧版存进这个范围的 `archive/`；内容没变不动。写入是原子替换。
- 类型：输入里的主题、观察带着 frontmatter 一起给。提示词教模型每个主题都在 `## 标题` 下面写一段 frontmatter：
  一句 `description`；死路保持 `kind: negative` 和它的 `anchor`、不并进正向主题；认领保持 `kind: claim`；
  被观察推翻的标 `status: refuted`，证实的标 `confirmed`（认领不标）；替代旧笔记写 `supersedes`。
  一个主题只有一种类型：规则、决定、做法放普通主题，不塞进死路或认领（认领做完就该删，会把它们一起带走）。
  - 新主题照写；更新已有主题时只换模型写了的键，没写的（`tags`、来源会话……）留着。
  - 所以把已有的死路 / 认领改回普通事实要明写 `kind: fact`，去掉状态写 `status: open`（提示词里教了）。

Memory **启用**时两颗工具 `register` 进 sampler 工具表（模型可直接调用，无需 `search_tool`/`use_tool`）。`DOCK_MEMORY=0` / 配置关闭 / 会话 `t` 关掉：从表移除（或调用返回 disabled）。会话 `t` 再打开则恢复常驻。

## 笔记的类型：frontmatter

笔记开头可以加一段 frontmatter（`---` 包起来的 YAML）。infra 只认下面几个键，别的键不管（留给应用）；不写就是普通事实、进行中。

```markdown
---
kind: negative        # fact（默认）| negative | claim
status: refuted       # open（默认）| confirmed | refuted
anchor: /api/login    # 说的是什么：路径、路径:行、URL、命令前缀、错误签名
tags: [trail]         # 应用自定义，infra 只存着不解释（以后订阅过滤用）
supersedes: old-note  # 替代了同一范围里的哪篇（文件名、[[链接]]、路径都取文件名；可以写成列表）
description: 一句话说这篇讲什么   # 模型写；索引优先用它
sessions: [0193…]     # Dock 写：写过这篇的会话，第一个是最初的
modified: 2026-12-17T08:30:00Z  # Dock 写：最后一次写盘（UTC）
---
# 一句话结论
```

- `negative`：试过不行的路。正文写清条件、做了什么、为什么不行、何时可以重试；最好写 `anchor`。
- `claim`：认领，谁在做什么，避免并行时重复劳动。
- 生成的 `MEMORY.md` 条目上标出 `负向` / `认领` / `已确认` / `已推翻`；被 `supersedes` 点名的标「已被 X 替代」。
  - `supersedes` 只在同一个范围里、按文件名对（索引和检索一致）；只看一跳，标的是直接替代它的那篇。
- 索引里主题按优先级排：负向、认领在前，普通事实居中，被推翻、被替代的最后（同组按路径）。
  索引放不下（每个范围 64 条 / 8KiB）时先保住负向和认领：别的代理每一步的索引增量里看得到别人证伪过的路。
- 检索结果多一行 `**Meta:**`（类型、状态、锚点、已被替代）；被替代的笔记分数减半。
  - frontmatter 不进检索块（只在 frontmatter 里出现的词搜不到），行号仍按原文件算。
  检索库 `chunks` 补了 `kind` / `status` / `anchor` / `supersedes` 四列（旧库打开时补列，不重建、不丢向量）。
- 用写文件工具写笔记时（记忆开着），认的键写错了（`kind: nagative`、YAML 不合法、`---` 没收尾），工具结果后面附中文说明、让它改了再写；
  只是建议的（负向笔记没写 `anchor`）写明「可以不改」。`bash` 写进去的不检查。
- dream 按标题更新已有主题时，原来的 frontmatter 留着、只换正文；模型给这一节写了 frontmatter 的，只换它写了的键。
- flush / dream 的输出里，模型写在节开头的 frontmatter 由 Dock 把关（`record::split_noted_sections` / `section_frontmatter`）：
  - `sessions` / `modified` 去掉（Dock 自己盖）。
  - 剩下的不是映射、或认的键写错了：不当 frontmatter，那几行原样留在正文里，不丢字。
- `description`：模型写，一句话。`MEMORY.md` 条目和记忆图谱的说明优先用它，没写退回正文第一行。
  - 收件箱里的观察写了也显示（没写的观察照旧只列标题）。
  - 没写时写笔记的工具结果里提示「可以不改」。
- `sessions` / `modified`：Dock 写盘时盖上（`record::stamp`），系统提示词告诉模型不用写。
  - 会话的写法是会话目录相对 `sessions/<cwd>/` 的路径：主会话是会话 id，子代理是 `<会话 id>/subagents/<agent id>`。
    没落盘的页（旁问页）不记。
  - 写文件工具写的笔记（`tools/execute` 里盖）：追加这一页的会话、换 `modified`。
    模型整篇重写时没抄 `sessions` 的，从写之前那份文件里接回来（`tools/pre-execute` 先记下）。
  - flush、`/remember` 写的观察：记被 flush / 记下的那一页。
  - dream 写的主题：记这一批观察的会话并集。dream 分不清哪节出自哪篇观察，所以可能多记无关的会话。
  - 最多记 8 个：超了留最初的一个和最近的 7 个。
  - 别的键、注释、正文原样不动；frontmatter 写坏了（没收尾、不是 YAML 映射）不盖，改对了下次写盘再盖。
  - 键名带引号（`"sessions":`）也认；换完读回来不是映射、或读出的不是要盖的值（比如锚点被别的键引用）就不盖。
  - 写回是原子替换（临时文件 + 改名）。
  - `bash` 写的不盖。
- `memory_get` 读到带 `sessions` 的笔记时，结果末尾列 `**Sessions:**`：每个会话的 `chat_history.jsonl` 路径。
  - 找不到的（会话删了、别的机器上记的）写明找不到。
  - 提醒模型按需 grep / tail，不要整份读。
- 实现：`dock-infra/dock-memory/src/record.rs`。

## 笔记之间的链接

笔记用 `[[文件名]]` 互相链接，语法和 Obsidian 一样。
记忆目录可以直接当 Obsidian 的 vault 打开。

- `[[prefs]]`：文件名不带 `.md`，不分大小写。
- `[[prefs|显示的字]]`：换显示文字。
- `[[prefs#小标题]]`：带小标题（解析时只看文件名）。
- `[[topics/prefs]]`、`[[global/topics/prefs]]`：带路径，点名某一篇。
- 围栏代码块和行内代码里的 `[[…]]` 不算链接。

同名时取谁：

- 先取链接所在 scope 里的，再取全局的，最后才是别的项目的。
- 同一档里主题（`topics/`）优先于观察。
- 文件名对不上时按标题再找一次（`[[审计日志改造]]`）。

谁会写链接：

- agent：记忆提醒里写了这条约定，写笔记时和索引里已有的笔记有关就链过去。
- `/flush`：只链记忆索引里有、或对话里原样出现过文件名的笔记，不编文件名。
- `/dream`：保留输入里已有的链接；主题之间用标题互相链接。
- 用户：在 GUI 的「记忆」页里建链 / 断链，或者自己编辑文件。

`memory_get` 的 `path` 可以直接给 `[[链接]]`、笔记名，
或索引里那种相对路径（`topics/prefs.md`）；相对路径一律按笔记引用找，不看进程的当前目录。
在全局和当前工作区里找；回包的 `**File:**` 是解析出来的真实路径。

实现：`dock-infra/dock-memory/src/links.rs`（解析与改写）、`vault.rs`（对到具体文件）。

## 记忆图谱与管理（GUI）

桌面 GUI 侧栏的「记忆」页。走 dock.1 的 `memory/*`，只认受信连接。
方法与回包见 `dock-surfaces/dock-gateway/README.md`「记忆图谱」。

图上有什么：

- 点 = 笔记。颜色分当前项目 / 全局 / 其他项目；主题实心，观察空心。
- 点的大小跟链接数走；没有链接的笔记散在外圈。
- 实线 = 链接，有方向（谁引用谁）；箭头默认只画悬停 / 选中那篇的。
- 虚线 = 相似建议：内容相近、还没链上的两篇。默认只画悬停 / 选中那篇的。
- 虚线圆 = 链接指向的笔记还不存在。
- 标签随缩放出现：链接多的大点先标；悬停 / 选中那篇和它的邻居总是标。

能做什么：

- 看：默认「当前项目 + 全局」，可切到全部项目；图谱 / 列表两种视图；按标题和正文搜。
- 类型：图上负向描红圈、认领琥珀虚线圈，被推翻 / 被替代的画淡；列表标签同样标出。
  - 字段是网关给的 `meta`（Dock 解析的 frontmatter），界面不自己解析。
- 按类型搜：搜索框和按条件着色都认 `类型:负向`（`kind:negative`）、`类型:认领`、`状态:已推翻`、`已被替代`，
  可以和普通的词一起写。
- 抽屉属性：说明在标题下；锚点、替代了谁 / 被谁替代（点了跳过去）、标签、来源会话。
  - 来源会话显示会话标题，点了打开当时那个会话；子代理的打开它所在的会话；删了的标「会话已不在」。
  - frontmatter 原文折在下面。
- 改：预览与编辑、新建、重命名、观察升为主题、移到全局 / 当前项目、遗忘。
- 链接：抽屉里「链接到…」、点虚线把建议转成链接、点实线断开、按住 ⌥ 从一篇拖到另一篇。
- 局部图谱：抽屉顶上画选中这篇 1–2 跳以内的邻居和它的相似建议，点一篇跳过去。
- 图谱设置（画布右上角）：箭头、全图显示相似建议、还没写的笔记、标签多少、点大小、线粗。
- 力导向：向心力、斥力、连线拉力、连线长度。设置记在本机。
- 按条件着色：最多 3 组搜索条件（同搜索框），命中的上色、其余变灰。
- 只给 3 组：图上任意两点都可能挨着，颜色再多在色觉障碍下分不清。
- 重命名文件时，别的笔记里指向它的链接跟着改写。
- 挪位置时，它指向别人的、别人指向它的链接都保持指向原来那几篇。

和开关的关系：

- 记忆关着也能看、能改：文件就在盘上，开关管的是 agent 用不用它。
- 只有直接放在 `topics/`、`observations/_inbox/` 下的 `.md` 能改。
- 嵌套目录和旧版平铺的 `observations/*.md` 只读。
- 遗忘和 `/memory` 里按两次 `x` 是同一条路：归档 + 墓碑 + 清检索条目。

实时：agent 或外部编辑器改了笔记，Dock 推 `memory/changed`，图就地更新。
生成的 `MEMORY.md` 不触发推送（记忆开着时每一步都会重写它）。

### 相似建议

不依赖嵌入模型：词频—逆文档频率向量的余弦相似度。
中文按相邻两字切，英文和标识符按词。

- 每篇最多连 3 条，分数低于 0.1 的不连（拿真实记忆目录校准）。
- 已经有链接的两篇不再建议。
- 笔记超过 1500 篇不算（回包 `similarSkipped: true`）。

实现：`dock-infra/dock-memory/src/similarity.rs`、`graph.rs`。

## Safety gates

- `memory_get` / `read_memory_file`：仅 `.md`；超过 `MAX_MEMORY_READ_BYTES`（256KiB）拒绝。
- `memory_get` / `read_memory_file`：只认全局 + 当前工作区（和旧版兼容目录），别的项目的工作区拒绝。
- `/memory` forget：超过 `MAX_FORGET_FILE_BYTES`（256KiB）拒绝删除（不整文件读入再 hash）。


## /memory list labels

Inbox notes show as `global|workspace/observations/_inbox/<file>.md` (not bare `observations/<file>.md`).

## Hybrid search & embeddings

FTS5 is always on. Optional `[memory.embedding]` (model + base + API key) enables
sqlite-vec hybrid search; missing config stays FTS-only.

## Forget

In `/memory`, press `x` twice to delete the selected topic/inbox note (archives
under `archive/`, tombstones in `memory_state.sqlite`, drops index rows).
`MEMORY.md` is not deletable.

## Deferred (not in this tip)

auto-capture from tool failures / drag_select.
