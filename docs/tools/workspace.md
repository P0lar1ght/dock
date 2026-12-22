# 工作区五颗工具

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

插件 `tools`（`workspace_tools`），ctx `"tools"`，工作区内建、不能被 register 盖掉。

`read_file` `grep` `search_replace` `bash`（别名 `run_terminal_cmd`）`write_file`

`glob` / `list_dir` 已删（2026-12，11 月起分别 78 / 93 次调用，bash 一万多次）：
看目录、找文件用只读 bash（`ls`、`rg --files`、`git ls-files`、`find`），
这类命令在任何权限档位都**不弹窗**（`tools::read_only::quiet_bash`：
只读命令判定同只读场景，再排除智能授权的硬清单，碰 `~/.ssh` / `.env` 的照问）。
同 Claude Code。

## 源码布局

五颗各自一目录，挂在 `dock-harness/dock-spine/src/tools/` 顶层（与 `ask_user/`、`browser/` 同级），**没有** `tools/workspace/` 伞目录：

```
tools/read_file/   tools/bash/
tools/write_file/  tools/search_replace/   tools/grep/   # grep 薄包装，引擎在 dock-base
tools/fs_common.rs          # resolve / parse_args / 字段解析
tools/workspace.rs          # 薄套件：specs / handles / execute_with（注册入口不变）
```

`workspace_tools` / `handles` / `specs` / `execute_with` 仍从 `tools::workspace` 导出，权限门 / preset 不受影响。


## 设计前提

**模型总是绕回 `bash`，很大程度上是因为内置工具真的更弱。** 所以先把工具修到值得用，再谈引导。引导只加厚了工具描述，**没有**往系统提示里加段（系统提示只有自带插件 `system-prompt` 给的基座、人设、协作段，和磁盘插件加的段）。

几颗的描述都是 Grok 那种 usage notes（不是一行字），且逐条点名对应的 shell 命令——`read_file` 之于 `cat`、`grep` 之于 `grep`/`rg`、`search_replace` 之于 `sed -i`——并说明为什么用工具更划算：不过权限门、会回报自己截断了多少。`bash` 描述里同一份清单写在**第一条**，用的是否定式（「文件检索别走 bash」），并点明 shell 的 `grep` 不读 `.gitignore`、会连 `target/` 一起读（同一趟仓库检索：工具几十 ms，bash 分钟级）。

### 为什么不学 codex 删掉 `grep`

codex 的模型侧文件面只有 `exec_command` + `apply_patch` + `view_image`，没有内容检索工具。它敢这么做有两个前提，dock 都不具备：

1. 它的 shell 强一档：PTY、session id + `write_stdin` 可续、`workdir`、`yield_time_ms` 10s 让出、按 token 计的 `max_output_tokens`。
2. 它没有 tool-level 的只读预设。

dock 的权限门 / preset allowlist **全是 tool-level 的**：`acp.rs` 的 `gated_builtin` 里有 `bash`、没有 `grep`；`presets/code/agents/explore.yml` 与 `plan.yml` 明确列 `grep`。搜索一旦归进 `bash`，只读场景里每搜一次都得先过只读命令判定（见下节），工具还是更顺。

**只读场景里的 bash。** 子会话能力档位是 `read-only`、或当前角色预设标了 `read_only: true`（内置 `explore` / `plan`、`/btw` 旁问页）——这些都给 `bash`，但不走普通的权限门，走 `tools::read_only`：`dock_base::read_only_shell::is_read_only_command` 判为只读的（白名单程序、无写盘重定向、无命令替换 / 后台、无 `find -delete` `git commit` `sed -i` 这类改动参数）直接跑、不问；其余一律 `Permissions::request_strict` 问用户——**自动批准和「以后都允许」都不算数**，「以后都拒绝」照旧生效；例外是子代理落在自动批准上（单独设的或跟这一页的，见 `docs/tools/task.md`「权限」）时直接拒、不弹。用户拒了，模型收到一句说明哪些能直接跑。判定宁小勿大：误判成要问只是多弹一次框。切段和找重定向按 shell 的引号与反斜杠转义规则来：引号里、转义过的 `|` `;` `>` `&` 只是字面字符（`grep -n "=>"` 算只读），转义过的引号不开引号（`echo \"a | rm -rf x \"` 里的 `rm` 照样是一段，要问）；引号没闭合按不是只读；`$(` 和反引号在哪儿都算。`gh` 只认 `pr view|diff|list|checks|status`、`repo view`、`issue view|list`（不带 `--web`）。

## 各颗的行为

### `grep`

**进程内 ripgrep**（`src/grep.rs`）：`ignore` 走目录、`grep-regex` 编译、`grep-searcher` 扫文件，**不 spawn `rg`**。旧的 `Command::new("rg")` + 手搓 `grep_walk` 兜底已删——那条兜底不读 `.gitignore`、regex 方言也不同，等于「装没装 rg 结果不一样」。

- 参数面：`glob` `type` `-i` `-C` `output_mode`（`content`/`files_with_matches`/`count`）`head_limit` `multiline`；`-A` / `-B` 仍照收，只是不进 schema（省 token）
- `type` 用 `ignore` 自带的 ripgrep 默认类型表（219 条，含 `rust`/`py`/`ts`/`go`…）；未知类型名降级成不过滤并在结果里说明
- NUL 字节即判二进制并停搜；单行超 1000 字符按**字符**边界截断
- 整趟 20s 墙钟预算，到点带回已扫到的部分并说明
- 空结果回报搜索范围与已施加的过滤——模型才分得清「真没有」和「搜错地方」
- **超过 5MB 的文件整颗跳过并报数**（对齐 Grok `grep` 的 `--max-filesize 5M`）：一颗几百 MB 的日志能把 20s 墙钟吃光，结果却看起来像「搜完了」。`path` 显式点名一颗文件时不设这道闸——那时跳过等于答非所问

**为什么是「按批并发 + 把每颗文件的准备工作挪到命中路径上」**，而不是直接并行扫：

| 版本 | dock 仓库 | grok-build/crates | CPU 重正则 |
|---|---|---|---|
| 纯顺序（旧） | 31.1 ms | 98.6 ms | 124.2 ms |
| 只并行扫描 | 28.4 ms | 95.6 ms | 103.4 ms |
| 并行扫描 + 惰性显示名 + 并发 `stat` | **17.1 ms** | **58.1 ms** | **69.2 ms** |

（release，best of 5，同一台机器，±10% 抖动。同树 `rg` 是 73 ms、`rg -j1` 121 ms；搜一个几十颗文件的小目录是 0.9 ms，走顺序路径。）

只把扫描并行掉只有 1.03–1.20x——说明瓶颈不在正则，而在**每颗文件都要付的串行开销**：`getcwd`（算相对显示名）、一次 String 分配、一次 `stat`。这三样现在都只在**命中**时才做，或者跟着扫描一起摊到多核上。遍历本身仍是顺序 + 路径排序（结果要可复现，`head_limit` 的「前 N 条」也只有顺序固定才有意义），并发只在「扫哪些文件」这一层，合并按原顺序进行，所以顺序路径与并发路径逐字同结果（`parallel_scan_matches_sequential_scan`）。

**批大小必须自适应**，否则上面那张表只对「要走完整棵树」的查询成立。一批是**扫完才合并**的，而 content 模式下额度提前填满是常态（默认 200 行，一颗热门文件就够）——批要是一上来就开到 `FILES_PER_WORKER × 核数`（14 核上是 448 颗），`grep "fn "` 得先白扫一整批才发现第 2 颗就够了。所以批从 16 颗起步，每批没填满额度就 ×4，直到满额。同一台机器、同一棵树（旧 = 纯顺序）：

| 查询（content，默认 head_limit） | 旧 | 固定 448 批 | 自适应批 |
|---|---|---|---|
| 稀有字面量（走完整棵树） | 29.7 ms | 17.7 ms | **16.4 ms** |
| `pub fn`（额度早满） | 2.2 ms | 7.8 ms | **1.8 ms** |
| `fn `（额度早满） | 1.6 ms | 7.7 ms | **1.9 ms** |
| `.`（第一颗文件就满） | 0.8 ms | 11.3 ms | **1.2 ms** |
| CPU 重正则（扫几百颗才满） | 16.6 ms | 8.6 ms | **13.1 ms** |

代价写明白：最后一行是自适应的取舍——放大系数调到 ×8 能把它压到 10.4 ms，但 `pub fn` / `fn ` 会涨到 2.8 ms（比旧实现还慢）。选 ×4 是因为它让**每一类查询都不慢于旧实现**，而不是拿常见查询去换少见查询。

`head_limit` 的额度由 `SearchAcc::absorb` 在**按序合并时**夹住，不能只靠传给单文件 `Collector` 的上限：那个上限是批开头取的，批内每颗命中文件都按它收，叠起来会冲破额度（head_limit=200 实收 300 行，页脚还照说 300）。回归用例是 `head_limit_holds_across_multiple_files`——单文件的用例盖不到，那时 `Collector` 自己的计数还管用。

### `search_replace`

`replace_all: false` 且多处命中时**报错并回报命中数，文件一个字节不写**。旧实现 `replacen(..., 1)` 静默改第一处——模型以为改的是自己瞄准的那处，实际可能是另一处同名代码。对齐 Grok / DSH。

### 每轮改动

`host::turn_changes`（插件 `turn-changes`，服务 `"turn-changes"`）记 agent 每轮改了哪些文件。
**看盘上真变了什么，不看用的是哪颗工具**：编辑工具、`sed -i`、格式化、代码生成、`mv` / `rm`、插件和 MCP 工具、后台任务都算。

怎么认：

- 编辑工具（`search_replace` / `write_file`）：跑之前存目标文件的原文，跑完再看一眼。
- 别的调用：跑之前、跑完各看一眼工作区，中间变了的就是它改的。
  - 听 `tools/start`（过了所有关卡、马上要跑才发），所以等批准时你自己改的不会算到它头上。
  - 按排除法：只读的、`task` / `workflow` 这类只派活的不看，其余（含认不出的插件工具）都看。见 `capability::may_touch_files`。
- 看工作区用「账本」（`turn_changes::ledger`）：一份私有的 git 索引，几千个文件看一遍二三十毫秒。
  - 项目是 git 仓库就从它的索引拷一份起步，新对象写进临时目录；**你的 `.git` 一个字节都不动**。
  - 不是 git 仓库也行，账本自带一个空仓库；`node_modules`、`target` 这类目录不看。
- 看哪些地方：会话所在的工作区和里面嵌套的仓库（子模块、克隆进来的，最近动过的 8 个），
  加上参数里提到的别的仓库（`cd ../other`、`workdir`、绝对路径，最多 3 个）和点了名的单个文件（被忽略的、仓库外的也认）。
  家目录、系统临时目录不看。

算谁的：

- 两次调用之间变的是你或别的程序改的，不记。你在 Dock 的文件面板里存的、审查里撤的也不记。
- 几条命令同时在跑（并行的子代理、同一个项目里的几个会话）：给指得最准的那条——点了这个文件的名、`cd` 进了它的目录；
  一样准的给刚跑完的那条。另一个会话也一样说得通时标 `unsure`，撤销不动它。
- 后台任务自己跑完的算起它的那一轮；被停掉的（开发服务器）不算，那段时间分不清是谁改的。
- 子代理（含 workflow 派的）改的顺着 `Subagents` 的父级找到页，算进那一页当前这一轮。
- 停止时没等到收尾的调用，下一次看的时候补记。

不当成「改了文件」的：

- `.gitignore` 挡住的产物（点了名的单个文件除外）。
- 整批进出的只记一句 `GitMove`（哪个仓库、几个文件）：切分支、拉取、合并、变基、`reset` 到别的提交（看 `HEAD` 的 reflog），
  克隆、新建工作树、现成的仓库挪进来、整个仓库被删。切过去之后又改的照样列；改完就提交的也列。

记录：

- 轮次 = 这一页日志里第几条用户消息（和网关投影的 `user_turns` 同序）；记录里另存那条消息的时刻，撤回后作废。
- 落盘在会话目录 `turn_changes/<序号>.json`（原文 + 改后全文 + 每个文件是哪几次调用改的）；会话没落盘只在内存。
  超过 1MB 或不是 UTF-8 的不存原文，只说变了；一轮原文合计超过 32MB 之后的也不存。
- 内容差不多的一删一建合成一条「挪了地方」。
- 统一 diff 在 `turn_changes::diff`（先去掉首尾相同的行再做 LCS，中间段太大就整段算替换）。
- 撤销只恢复现在还是那一轮改完样子的文件；之后又被改过的、中间夹着别人改动的、说不准是谁改的报冲突。

认不出的：

- 命令跑着的同时，你用别的编辑器改了同一个工作区里的文件：会算成命令改的。
- 太大的项目（没跟踪的文件超过 2 万个时只看已跟踪的；不是仓库又超过 2 万个文件 / 256MB 的不看）、连着两次看不了的工作区：只剩编辑工具那一路。
- 整个仓库被删之后，里面有过什么：原文跟着没了，只说个数，撤销不了。

网关投影见 `dock-surfaces/dock-gateway/README.md`「每轮改动」；GUI 是一轮结束后的改动卡和右侧「审查」面板。

### `bash`

新增三个参数：

- `timeout_ms`——**只能收紧不能放宽**，上限仍是 `DOCK_BASH_FOREGROUND_MS` 的 5 分钟
- `workdir`——不存在直接报错，不让命令在意外目录里跑掉。注意命令内的相对路径此后相对 `workdir` 解析
- `description`——5–10 词，进 `JobSnapshot`
  - TUI / GUI 的 bash 卡：有描述时标题是描述，旁边只挂主程序名（`find`、`cargo test`），展开看完整命令。
  - 权限弹窗：首行 `$ 完整命令`，描述另起一行（`permission_summary`）。
  - 描述是模型写的：只作补充，不替代命令；命令永远完整显示在前。

前台命令跑着的时候，打印的东西一段段推给界面（`Sessions::push_tool_output` → `session/tool-output`，
最多 100ms 一段、每段最多 16KB）。只给人看：不进日志、不进模型，结果仍以工具返回的为准。
子代理的页不推。

**前台预算到点 = 转后台，不是 kill。** `Jobs::detach` 把 `foreground` 翻成 `false`，进程一点不动，返回已产出的输出 + `job_id`。它跑完会自动通知模型（退出码和输出结尾，见 [jobs](jobs.md) 的 `job-notify`），不用干等；返回里带输出文件路径（转后台那一刻起落盘），要看中途的输出用 `read_file` 读它。

旧行为是 kill + 「需要跑完就用 `is_background: true` 重跑」，那是双重浪费：已经跑掉的几分钟扔了，重跑还要再花同样的时间，而且大概率**再超时一次**——`cargo build` 不会因为重跑就变快。命令已经过了权限门、进程还活着，留着它严格更优。

三处刻意的边界：

- 返回文案**不以 `Error:` 开头**。模型看到 `Error:` 的第一反应是重试或换路子，而这次它什么都没做错，只是命令比预算长。
- **取消（用户按 Esc）仍然是 kill**，不是转后台——那是明确要它停（`bash_cancel_still_kills`）。返回以「已中断。」开头，写明运行了多久、可能已经部分执行，后面带中止前已产出的输出（`interrupted_tool_result`）；循环在 Stop 后等工具 1 秒收尾，正是为了收到这一份。
- **没挂 `"jobs"` 服务时（单测、精简装配）退回 kill + 报错**：那时的任务表是本次调用临时起的本地表，随调用一起析构，发出去的 `job_id` 没人查得到。宁可诚实地失败，也不发空头支票（`bash_timeout_without_a_jobs_service_still_kills`）。

**插话在等 = 同样转后台。** 用户在一轮进行中插话（`TurnControl::request_yield`）时，前台命令再给 2 秒（`STEER_GRACE`），还没跑完就走同一条转后台的路，抬头写「用户发来了新消息，已运行 …」，让插话尽快在下一个步骤边界送达。2 秒内跑完的照常返回；没有 `"jobs"` 服务时不转、等它跑完（`bash_yields_to_a_steer_by_backgrounding` / `bash_short_command_finishes_despite_a_steer`）。

已知代价：命令不再被超时兜住，一条跑飞的命令会一直跑到会话结束（和 `is_background: true` 的任务同一处境，目前都没有后台兜底上限）。`kill_task` 是唯一的收口。

「取消带回已产出输出」不变。

**沙箱**（见 [SANDBOX.md](../SANDBOX.md)）：
这一页开了 `/sandbox` 时，命令在系统沙箱里跑、不弹权限框。
参数 `sandbox`：不传就是在沙箱里跑；
传 `false` 是要出沙箱，照常过权限门（弹框写明「不进沙箱运行」）。
沙箱没开时这个参数不起作用。

- 关卡（`host::sandbox::gate`）判「沙箱里跑」后，经任务局部变量把档位交给工具体。
  工具体**一定**在沙箱里跑它，包不上就报
  `Error: 沙箱包不上这条命令，没有运行：…`，不退回沙箱外。
- 只读场景（只读子代理、`/btw`）用只读沙箱，替代只读命令分类。
- 命令失败且输出像被沙箱拦了（`dock_sandbox::looks_like_denial`），
  结果末尾接一句 `[沙箱] …`，告诉模型可以带 `"sandbox": false` 重跑。
- Linux 上命令改了 `.git/hooks` 等，跑完会被还原，结果里也有一句 `[沙箱]`。

沙箱开着时 `write_file` / `search_replace` 写在沙箱可写范围内不弹框；
`read_file` / `grep` 的目标在拒读名单里（`~/.ssh` 等）要先问。

### `read_file` / `write_file`

`read_file` 按 Grok 顺序分流：字节读入 → 图片（magic / 扩展名，压缩进 `ToolResult.images`）→ PDF（`pdf_oxide` + `rendering` 在 spine；**默认 `format=image`** 按页渲 JPEG→`UserImage`，与 Grok 一致；`format=text` 抽文本；`pages` 超 10 页必填，每呼最多 20 页，对齐 `MAX_TOOL_IMAGES=20`，50MB / 60s，DPI 150 / JPEG q85）→ PPTX（DrawingML，`--- Slide N ---` + notes）→ binary gate（对齐 Grok `BINARY_EXTENSIONS`，docx 等拒绝；pdf/pptx/已识别图片豁免）→ 文本分页。技能 markdown（`**/SKILL.md` 与 `skills/` 路径下的 Markdown）以及工程指令文件（`AGENTS.md` / `CLAUDE.md` 等）在 **token 上限**（25k，非字节）内整读，显式 `offset`/`limit` 仍走窗口。

`write_file` 行为未变。

## 输出预算

统一走 `src/tool_output.rs`（从 `mcp/discover.rs` 提出来的共享层，`use_tool` 与内置工具共用）。三层，缺一层就会丢信息：

1. **语义分页**——grep 数匹配行，不按字节切
2. **回报总数**——`showing N of M`；额度填满就停时说 `at least`，**绝不谎报精确总数**
3. **溢出落盘** `$DOCK_HOME/tool-output/<call_id>.txt` 并在提示里回路径

有第三层，「截断」就不是丢信息，而是把信息从上下文降级成**可寻址**：模型能用 `read_file` / `grep` 把剩下的捞回来。

**落盘之后内联只给预览，提示按行寻址**（#174）。

- `cap_bytes`（`use_tool`、grep 正文兜底）：只内联开头约 2KB，停在换行处。
- 提示报全文的字节数、行数，以及从哪一行接着读（`read_file offset=N`）。
- 行号口径同 `read_file`（`split_inclusive('\n')`）。
- 原先内联 20KB 只报字节，模型不知道看过的是第几行，只好从第 1 行重读。
- 写盘失败没有文件可读，才退回内联整个字节帽。

**只落内联之外还有的东西。** grep 搜到 `head_limit` 就停，没有更多结果，所以不落盘。
原先把内联那份原样写成文件、叫模型去读，读回来全是重复。拿更多靠收窄或调大 `head_limit`。
字节帽只套在 grep 正文上，页脚（`at least N`）和搜索范围不会被切掉。

齐质列表**保头丢尾**——不做头尾各留一半的挖洞式截断，中间挖掉模型无从知道挖了什么。
`bash` 的输出由 `jobs` 自己处理：给人看的保头尾，给模型的落盘后只给开头预览（见 [jobs](jobs.md)）。

## 落盘文件的命名与清理

文件名是 `<进程前缀>-<清洗过的 call_id/job_id>.txt`。
提示里给的是**绝对路径**：`DOCK_HOME` 可以是相对路径（按进程 cwd 解析），而 `read_file` 按会话 cwd 解析，`/cd` 之后两者不同。

**进程前缀不是装饰。** `Jobs::seq` 每进程从 1 重新计数，没有前缀时 `job-3.txt` 会跨重启复用，而旧会话历史里还写着那条路径——`/resume` 之后模型按路径读回来的会是**另一条命令的输出**。缺文件只是读不到，读到错的东西更糟。`call_id` 通常唯一，但 `stream_acc` 在 id 缺失时兜底成 `call-0`，同样会撞，所以前缀对所有落盘一视同仁。

清理由 `gc_spill_dir()` 在 `install_app` 开头跑一次：先删超过 **7 天**的，仍超 **512MB** 总量就从最旧的接着删。**只在启动时跑**——那一刻本进程还一个文件都没写，删不到正在用的；会话中途跑才有那个风险，所以不提供定时清理。全程 best-effort，读不动目录或删不掉文件都直接放过，绝不影响启动。

`tool-images/` 与 `screenshots/` **还没有清理**，同样无限增长。

## 依赖

`ignore` / `globset` 原本就随 `dock-surfaces/dock-tui/fuzzy-file-search`（crate `xai-fuzzy-file-search`）进了二进制，这里提成 `dock-spine` 的直接依赖（无新包）；`grep-searcher` / `grep-regex` / `grep-matcher` / `encoding_rs_io` 是 4 个新包，全是 ripgrep 家族。
