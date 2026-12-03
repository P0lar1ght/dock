# 后台任务与进程表

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `jobs`

- **ctx**：`"jobs"`
- **模型工具**：—

进程表。bash `is_background`（以及仍然接受、但不在 schema 里登记的 `block_until_ms: 0`）用它，**前台 bash 也在这张表上**（`foreground: true`，只为让 TUI 边跑边读输出；不进 tasks pane、不进 `kill_task` 的在跑清单，结束即摘掉）。前台预算到点时 `Jobs::detach` 把 `foreground` 翻成 `false`——**进程不动**，那条命令就此变成一条普通后台任务（进 tasks pane，开始落盘，见下），详见 [workspace](workspace.md) 的 `bash`。stdout / stderr **并发抽干**——顺序读会在任一侧写满 64KB 管道缓冲时把子进程永久堵死。输出流式累积，内存里留头 4KB + 尾 16KB（共 20KB，对齐 Grok `output_byte_limit`），不超就原样返回。**超出预算时边跑边把完整输出落盘**到 `$DOCK_HOME/tool-output/<job-id>.txt`，这时给模型的（bash 结果，走 `Jobs::model_snapshot`）只有开头 2KB 预览，停在行边界上，同 Claude Code。截断提示报全文字节数、行数，给出接着读的 `read_file offset=N`，以及读最后 50 行的 offset（结论多在结尾）（#174；原先内联头 4KB + 尾 16KB 只报字节，模型不知道看过的是第几行，只好从第 1 行重读）。落盘失败时退回内联完整的头 4KB + 尾 16KB；中途追加失败（磁盘满）同样放弃落盘、删掉残缺文件、退回头尾。落盘**只试一次**：跨过阈值那一刻没开成、或追加失败放弃之后，都不再重开——那时中间的字节已经丢了，重开只写得下头尾，是一份残缺的「全文」。给人看的（TUI 任务行、输出查看器，走 `snapshot` / `list`）不缩，仍是头 4KB + 尾 16KB：人要看最新进度和报错。落盘**必须在跨过阈值之前发生**：`push` 里的 `tail.drain` 是即时丢弃，命令结束或超时时中间字节早已不在内存里，那时再落盘只能落到已经截断过的那一份。未超预算的前台命令不建文件。

**后台任务一起就落盘**（`OutputBuf::spill_from_now`；
前台命令在 `detach` 那一刻起）：没有查询工具，完整输出只能去文件里读。
bash 的返回（`output: <路径>`）、`monitor` 的返回、跑完通知都给这个路径，跑到一半也能用 `read_file` 读已经产出的部分。
写盘失败就没有路径，通知如实说只剩结尾。
任务编号整个进程共用一份（`JOB_SEQ`）：文件按「进程前缀 + id」命名，各数各的话两张表的 `job-1` 会写进同一个文件。

**stdin 接 `/dev/null`**（前台、后台、monitor 都是，同一条 `run_job`）：不设就继承 Dock 自己的 stdin，TUI 里一条 `read` / `[y/N]` 会跟界面抢键盘或一直挂着。
要输入的命令读到 EOF 当场失败。
交互式命令（PTY + 输入工具）评估过，先不做：绝大多数都有非交互写法（`-y`、`python -c`、heredoc），要密码的本来就该交给用户。


每条任务记下**起它的那一页**（执行期 ctx 的会话身份：`main` / `main#N`，子代理是它的 id；不在哪一页的一轮里起的是 `None`）。
主会话的页还记下**起它时显示的会话**（落盘会话 id，`Job::session`）。任务跟着会话走（`jobs::route`）：
- 通知送给**现在显示着那段会话**的页（`page_showing`），不送进碰巧占着这一页的别的会话。
- 那段会话哪一页都没显示（`/new`、`/resume` 换走了，或关掉了）：跑完通知替它收着
  （`Subagents::hold_job_notice`），会话回到某一页（`session/reset`）时送进来，不叫醒。
- monitor 的逐行事件在会话不在场时丢掉（跑完通知里有完整输出文件）。
- 会话没有 id（没落过盘）的照旧按起它的那一页。
- 页换会话时，跟着旧会话脱离的子代理起的后台任务一并停掉（孩子已经停了）。
后台任务（含转入后台的前台命令、monitor）跑完时发 `job/finished`（载荷 `JobFinished`：归属、怎么结束的 `JobEnd`、跑了多久、输出结尾至多 2KB、总行数、落盘路径）；前台命令照常跑完不发——结果已经随那次调用交回。
`Jobs::detach` 与收尾互斥（`settle` 锁）：已经跑完的命令转不了后台（返回 `false`，调用方照常交回结果），否则一条刚转后台的命令会既不随调用交回、也收不到跑完通知。

## `tool-jobs`

- **ctx**：→ `"tools"`
- **模型工具**：`kill_task`（按需）

停后台 bash 与 `monitor`。
**子代理不是作业**：`kill_task` 看不见子代理（它们走 `send_message` / `list_agents` / `interrupt_agent`，见 [task](task.md)）。

**没有查询工具**（以前的 `job`，列 / 读 / 等，已删）：同 Claude Code（后台 Bash + 跑完通知 + 读输出文件 + TaskStop + Monitor）。
删之前的实测：有了跑完通知之后，`job` 的 110 次调用里 66 次是带等待的干等、44 次读输出、0 次清点；
更早 276 个会话里带等待的 436 次，timeout 中位数 240s、124 次等到点还没跑完。
现在：

- 要结果：前台 bash（300s 预算，到点转后台不杀），或后台 bash 等跑完通知。
- 看进度 / 全文：`read_file` 读输出文件（见上，后台任务一起就落盘）。
- 每出一次某种行就要知道：`monitor`。
- 清点：`kill_task` 收到不认识的 id（或没给 id）时列出还在跑的后台任务（`[running 12m04s] job-3 命令`，不带输出正文）。人看用任务面板。

`kill_task` 的参数叫 `job_id`（与 bash / monitor 返回的 `job_id:` 同名）。
旧名 `task_id`、数组形 `job_ids` / `task_ids`（取第一个）继续认：`/resume` 回来的历史里全是旧参数名，模型照抄是常态，认下来比回一句「参数名错了」便宜。
还在跑的被它停掉，记「已交代」（`Jobs::mark_reported`）并发 `job/reported`：不再为它发「被停掉了」的通知（模型自己停的，它知道）；
已经跑完的不记，那条通知它还没看到。

`kill_task` 进权限门（`gated_builtin`）。

## `job-notify`

- **ctx**：—（听 `job/finished` / `job/reported`，live `"subagents"` `"jobs"`）
- **模型工具**：—

后台任务跑完，主动告诉起它的那一页，同 Claude Code 的后台命令完成通知。
通知走**子代理信箱**（`Subagents::notify_job_done`），不另开通道：

- 那一页在跑：下一步开始、采样之前送到（`drain_parent_mailbox`），不夹在工具调用和结果中间。
- 那一页闲着：叫醒它开一轮（会话 actor 的信箱轮），不用用户再发话。

不叫醒的情况：

- 模型自己用 `kill_task` 停的（见上）：不发；已经排进信箱的撤掉（`retract_job_notice`）。
- 被别处停掉的（任务面板）：送，但不叫醒，那一页下一次采样带上。
- 子代理起的：按子代理的身份进信箱，在它下一步带上；不叫醒（子代理只由父级叫醒），子代理收掉时一起丢掉。
- 没有归属的（不是在哪一页的一轮里起的）：不发。

同一页一秒内跑完的几条攒成一次送（`BATCH_WINDOW`），免得前后脚跑完的任务让那一页连开几轮。

正文（`render_notice`）写明：哪条、怎么结束的（`exit N` / 被信号终止 / 被停掉 / 没能启动）、跑了多久、命令和描述、输出结尾（至多 2KB，从一行开头起，报总行数），以及完整输出去哪读（输出文件的路径；写盘失败就说只剩结尾）。`monitor` 的退出通知不贴结尾：stdout 各行已经作为事件送过，只给路径。到期（`JobEnd::Expired`）写「到了 timeout_ms，已停掉，还要盯就重新起一个」。
开头一句说明这是后台任务的完成通知、不是用户的消息。

**不推进展**：普通后台命令只在退出时通知一次；要看进展就读输出文件，或者用 `monitor`。

## `tool-monitor`

- **ctx**：→ `"tools"`（live `"jobs"`、`"subagents"`）
- **模型工具**：`monitor`（按需，由预设 `on_demand_tools` 决定）

同 Claude Code 的 Monitor：命令的 **stdout 每一行是一个事件**，边跑边推给起它的那一页，走子代理信箱（`ParentNotice::JobEvent`，和跑完通知同一个信箱）：那一页在跑就在下一步带上，闲着就叫醒它开一轮；
子代理起的进子代理信箱、不叫醒。
以前每行只记在任务上、跑完才通知一次，`timeout_ms` / `persistent` 只印在返回里、从没生效。

- `Jobs::start_monitor`：stdout 每块抄一份进通道（stderr 不是事件，只进输出文件）；
  `relay` 切行（跨块残行、`\r\n`、空行不算），第一行到了再攒 200ms 成一条；
  一条最多列 40 行（多的报条数），一行最多 400 字节。
- **刷屏**：一分钟超过 120 行就停掉，发一条说明（收窄过滤再起），不再另发「被停掉了」。
- **到期**：`timeout_ms` 默认 5 分钟，收在 1s–30min，收过的在返回里报原值；
  到点停掉，按 `JobEnd::Expired` 发通知，要接着盯就重新起。
  `persistent` 已删（传了照收，返回里说不支持）。
- 一个 monitor 打完就退出时，退出通知报 exit 码。
- 描述按 Claude Code 的要点写：只要一次通知用后台 bash + 满足条件就退出的命令；过滤要盖住失败信号；管道每一级要按行刷新（`grep --line-buffered`），`| head` 攒满才出。

沙箱开着时和 `bash` 一样在沙箱里跑，也认 `"sandbox": false`（见 [SANDBOX.md](../SANDBOX.md)）。
沙箱里的命令经 `Jobs::start_monitor` 带上 `SandboxRun` 起，跑完由它比对受保护路径、接上拦截提示。
