# 工具清单

对照当前 `install_app` 与 `dock-spine` 源码，不是愿望列表。硬规则见 [AGENTS.md](AGENTS.md)，插件树见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)，斜杠 / 快捷键 / overlay 见 [CLI.md](CLI.md)。

本文件是**索引**：插件粒、权限门、缺口、不要做的事。单颗工具的细节在 [docs/tools/](docs/tools/)，**改一块只读对应那一份**。

核对：`cargo test -p dock-spine --test round -- install_app_registers`。`install_fakes` 是 echo，**没有**下表能力工具——不要拿 echo 测试当产品清单。

---

## 原则

1. **一切皆插件。** 新工具是一颗（或一套）Cordis 插件，`inject: ["tools"]` 后 `ctx.tools.register()`。不要焊进 `event_loop` / `agent-loop`。
2. **一张 `"tools"` 表。** 粒度是套件：`tool-web` 同时 register `web_search` + `web_fetch`。MCP 是一颗插件连一个 server，工具仍进同一张表，公名 `mcp_{server}__{tool}`，不能盖掉 `bash`。
3. **先复制 Grok，再改成 Cordis。** 工作只在 `dock/`；不改、不 path-dep `grok-build/`。`cp` 过来再剥依赖（`register_resource!`、`tracing`、schemars、xAI 账号 client）。
4. **Live-lookup。** 调用点 `ctx.get` / `ctx.require`，不要把 `Arc<T>` 关进长生命周期闭包。
5. **扩展走 waterfall**（`tools/pre-execute`、`tools/execute`、`system-prompt/assemble`、`agent/turn-end`、`agent/step-start` 等），不在 loop 里分支。「这次调用不该这么跑」是 `tools/pre-execute`（夹在允许名单的两次检查之间——入站一次挡模型越界、改写后一次挡插件替它越界，所以改道逃不出预设的工具集——再往后才是权限门，可 `rewrite` / `deny`；门读的是改写**之后**的名字，所以 `bash` 改成 `read_file` 真的会少弹一次权限）。「出了文本但还不该收尾」是 `agent/turn-end`，「跑到一半要提醒」是 `agent/step-start`，不是再加一个 `if`。这三条子代理开轮 / 收尾时同样会跑，而 handler 只拿得到主会话的 `Sessions`——会写会话或消费一次性状态的，先看载荷里的 `identity`。
6. **MCP / 可选能力 fail-open。** 没配置或连不上时插件仍 Active，不让 `install_app` 失败。
7. **不接 Grok 账号产品。** 登录、账单、分享、marketplace、Imagine、voice、dashboard：不做。核心 agent 能力要补。本会话 token 账本不算账号产品，见 [CLI.md](CLI.md) `/usage`。
8. **产品面要跟上。** 新工具要有：register 进 specs（低频的写进预设 YAML 的 `on_demand_tools`，走 `search_tool`，见 [agent-presets](docs/tools/agent-presets.md)）、execute 路径、该挡的权限门、人看得见的 slash / TUI（记 [CLI.md](CLI.md)）。用户可见文案中文；底栏 `Enter:send` 那种短 hint 保持英文无空格。
9. **工具表的顺序是缓存面，不是审美。** `specs_for_model_on` 把「名册里每个预设与角色都允许的工具」排在前面，其余（会被某个角色过滤掉的、`task` 这种 schema 随名册改写的、MCP / 按需的）排在后面；组内顺序不变。排序键只看名册、与当前预设无关，所以**子代理那张表是主会话那张的真前缀**。tools 排在整份 prompt 最前，中间少一项就让后面整段前缀作废。子代理 spawn 经 `AgentPresets::overlay_with_order` 继承父会话的排序依据——`overlay` 只带一个角色预设，自己算的分组和父会话对不上。
10. **测的是树，不是 stub。** 清单以 `install_app` 挂上的插件和 `Tools::specs()` 为准，不要留同名但走另一套 end state 的假实现。

---

## 已有（`install_app`）

挂载顺序见 `dock-harness/dock-spine/src/bundle.rs`：能力插件在 `workspace_tools` 之后、`llm` 之前；`compact` 在 `llm` 之后（要注入 `"llm"`）。

| 插件 | ctx | 模型工具 | 一句话 | 细节 |
|---|---|---|---|---|
| `tools`（`workspace_tools`） | `"tools"` | `read_file` `grep` `search_replace` `bash`（别名 `run_terminal_cmd`）`write_file` | 工作区内建五颗，不能被 register 盖掉；看目录用只读 bash | [workspace](docs/tools/workspace.md) |

> 布局标准：一能力一顶层目录（`dock-harness/dock-spine/src/tools/<tool_name>/`）。五颗文件工具各自一目录 + `fs_common.rs` + 薄 `workspace.rs` 套件调度；详见 [workspace](docs/tools/workspace.md#源码布局)。
| `jobs` | `"jobs"` | — | 进程表；前台 bash 也在表上 | [jobs](docs/tools/jobs.md) |
| `tool-jobs` | → `"tools"` | `kill_task`（按需） | 停后台 bash 与 monitor（不管子代理）；不认识的 id 列出还在跑的 | [jobs](docs/tools/jobs.md) |
| `tool-monitor` | → `"tools"`（live `"jobs"`） | `monitor`（按需） | 长命令 stdout 每行一个事件推给起它的那段会话，会到期 | [jobs](docs/tools/jobs.md) |
| `job-notify` | —（听 `job/finished`） | — | 后台任务跑完通知起它的那段会话（不在场就先收着），闲着就叫醒 | [jobs](docs/tools/jobs.md) |
| `slash` | `"slash"` | — | 斜杠命令表：各功能插件 `register_command` 登记命令（宿主无关的带 handler，TUI / 网关共用），附加命令不能盖掉它们。`kind`：`prompt` / `overlay` / `slot`（开已登记的 `tui.slots` id）/ `tool`（`text`=工具名，直接 `Tools::execute`，结果 Notice，权限门仍生效） | — |
| `tui.slots` | `"tui.slots"` | — | 动态包登记的插槽（数据+回调，不是 ratatui widget），不分端：TUI 画成通用 `Overlay::Slot`，GUI 经网关 `surface/*` 拿正文与动作按钮；可交视图树（`docs/PLUGIN-VIEWS.md`），两端按视图画；动作点击即 `on_key(动作 id)`，增删 / 操作 / `host.slot_changed` 发 `tui.slots/changed` | — |
| `skills` | `"skills"` | — | 发现 `SKILL.md`，登记 slash extras；目录由自带插件 `listings` 放进对话（视图 `skills`） | [skills](docs/tools/skills.md) |
| `tool-skills` | → `"tools"`（live `"skills"`） | `skill` | 按需读 `SKILL.md` 正文 | [skills](docs/tools/skills.md) |
| 自带策略插件（Rhai） | → `system-prompt/assemble` `agent/step-start` `agent/step-end` | — | 系统提示、`AGENTS.md` / 记忆 / 目录 / 名册 / 日常聊天背景、循环守卫都是 `dynamic_runner/builtin/` 下的 Rhai 脚本，读视图（`host.view`）拼；同名插件盖得住，预设名单管不住 | [project-instructions](docs/tools/project-instructions.md)、[HARNESS-POLICY](docs/HARNESS-POLICY.md) |
| `agent-presets` | `"agentPresets"` | — | YAML 人设 + 工具允许名单 + 技能 / MCP / 插件范围 + 分组 / 共享状态（经视图 `preset` 由自带插件 `system-prompt` 写进人设段与协作段）；`task` 的 `subagent_type` enum 来源 | [agent-presets](docs/tools/agent-presets.md) |
| `tool-web` | → `"tools"` | `web_fetch` `web_search` | Grok SSRF / 同 host 重定向 / htmd。`web_search` 无 xAI 账号，走同一套 fetch 打公开 HTML 索引 | [web_fetch](docs/tools/web_fetch.md) |
| `tool-browser` | `"browser"` | —（工具在内置 MCP `browser`，见下） | `/browser` 薄驾驶舱 | [browser](docs/tools/browser.md) |
| `tool-computer` | `"computer"` | — | CUA C0 薄驾驶舱；桌面键鼠经 `cua-driver` MCP | [computer](docs/tools/computer.md) |
| `tool-todo` | `"todos"` + `"tools"` | `todo_write` | Grok merge/replace（同时最多一个 `in_progress`，新状态 `awaiting_user`）+ 回合末只记账 / 回合中与下一轮开头提醒 waterfall | [todo](docs/tools/todo.md) |
| `tool-ask-user` | `"ask"` + `"tools"` | `ask_user_question`、`handoff_to_user`（请用户在浏览器面板里接手，按需） | 事件 `ask/pending` | [browser](docs/tools/browser.md) |
| `tool-scheduler` | → `"tools"`（live `"cron"`） | `scheduler_create` `scheduler_list` `scheduler_delete`（按需） | 包着已有 `"cron"`。六种触发：`interval` 固定间隔（相位从建任务起算，晚触发不漂）、`cron` 5 段表达式（本机时区，croner 算下一次、处理夏令时）、`at` 只跑一次、`watch` 条件命令（每隔 `watch_every` 在会话目录 `bash -lc` 跑一次，`fire_when` changed / succeeds / fails / matches 满足才发提问并附命令输出；除 changed 外边沿触发，建好时就满足的第一次检查就触发；`watch_every` 短于 1 分钟报错；命令自成进程组，跑完或超时（120 秒）连它留下的子进程一起停掉；检查不花 token）、`files` 文件变化（notify 监听、目录递归、防抖，附改了哪些文件；.git / node_modules / target / .dock 与任务自己那一轮跑着时的改动不算；`/`、家目录和它的上级这类太宽的根直接拒）、`manual` 只手动（桌面端「立即运行」、`dock schedule run`、网关 `schedule/run`）。`new_session` 每次在同一个项目新开会话（预设照建任务那一页）。任务**落盘**（`$DOCK_HOME/schedules.json`，version 2，读得懂 v1、写回时升级；更新版本的不写回）、**属于发起它的会话**，跨重启继续跑；到点送进那个会话（关着就后台开页），上一次还在队里 / 还在跑就记成「合并掉」不再叠。错过的（晚 2 分钟以上：Dock 没开 / 睡着）不逐次补，`catch_up` 的补一次并在提醒里写晚了多久（默认 cron / at 补、interval 不补），不补的对齐到下一个未来时刻、一次性的作废并留说明。过期：比一天还勤（含检查间隔）的默认 7 天、其余不过期，`expires_in` / `max_runs` 可改（手动运行、`fire_immediately` 不占次数）。`paused` 暂停 / 继续（继续时跳过暂停期间的时刻）。每个任务留最近 20 次运行（原因、送达 / 合并 / 失败、进了哪个会话）。工具只看得到、改得了本会话的任务。带 `watch` 的创建 / 修改单独一个权限键 `scheduler_create:watch`（摘要首行是命令；对 `scheduler_create` 的「始终允许」不覆盖它；摘要写明对它点「始终允许」= 以后任何条件命令都不再问）；`files` 里有项目目录外的路径（`..` 出去、绝对路径、`~/`、指到外面的符号链接）同样单独一个键 `scheduler_create:files`，摘要列出那些路径。每个任务有自己的授权档位 `approval`：那几轮按它批、不看那一页的档位，默认智能授权；模型只能选 `smart` / `ask`（改的时候只能收紧），始终允许只有用户在桌面端 / 受信连接里能设；那一轮的权限请求等 15 分钟（每个任务可改，0 = 一直等）没人点就按拒绝处理，工具结果告诉模型用户不在，运行记录记一次「等审批超时」。多个 Dock 进程共用 `$DOCK_HOME` 时只有持有者触发、跑命令、挂监听，持有者退出由下一个活进程接管。文件读写失败（写坏了）照实报错，不当成「没有这个任务」，也不拿空表覆盖。驱动自己开出来的页（新会话、为送提问重新打开的）闲置 10 分钟就关掉（终端正看着的、还在跑 / 等你 / 有旁问页 / 子代理 / 目标的不关），会话留在盘上。最多 50 条；`task_id` 原地更新（可换触发方式）。滚动区 Loop 卡；`/tasks` 里 `x` / `[✗]` 关闭、`p` 暂停、`r` 立即运行 | — |
| `tool-task` | `"subagents"` + `"tools"` | `task` `send_message` `list_agents` `interrupt_agent`（后两颗按需） | Grok coordinator + dock `ChildRunner` isolate；`subagent_type: self` / `context: fork` 分出自己或叠加角色、保住前缀缓存；`team` 同组的孩子之间能直接互发 | [task](docs/tools/task.md) |
| `tool-project-task`（dock-orchestrator） | → `"tools"`（live `"tabs"` `"subagents"` `"roster"`） | `project_task`（Master 常驻） | 在项目里开会话或接着已有会话跑任务、`list` 看各项目在干嘛；那一轮结束时把回复送回派活的会话并叫醒它；Master 驱动项目用 | [project-task](docs/tools/project-task.md) |
| `tool-memory` | `"memory"` + `"tools"`；`MEMORY.md` 注入挂 `agent/step-start`（order 7，不进系统提示） | `memory_search` `memory_get`（启用时常驻） | `$DOCK_HOME/memory/{global,workspace-<slug>}/{topics,observations}/` + FTS `search.sqlite` + 可选 sqlite-vec hybrid（crate `dock-memory`）。默认关；`[memory] enabled` / `DOCK_MEMORY=1`。启用时 `register` 进 sampler；关则从表移除。旧 `~/.dock/memory` 只读兼容。笔记之间用 `[[文件名]]` 链接，GUI 有关系图，见 [docs/tools/memory.md](docs/tools/memory.md) | `/flush` `/dream` `/memory` `/remember` |
| `tool-goal` | `"goal"` + `"tools"` | `update_goal`（按需） | Grok oneshot ack + drain，带续跑 waterfall | [goal](docs/tools/goal.md) |
| `tool-lsp` | `"lsp"` + `"tools"` | `lsp`（按需） | Grok `LspManager`/`dispatch`，没服务器时 fail-open | [lsp](docs/tools/lsp.md) |
| `tool-workflow` | `"workflows"` + `"tools"` | `workflow`（按需） | Grok Rhai 引擎 + 目录 reminder | [workflow](docs/tools/workflow.md) |
| `mcp-client` | `"mcp"` + `"tools"` | `search_tool` `use_tool` `list_resources` `read_resource` | stdio + Streamable HTTP；BM25 检索、schema 去重、15KB 预算；Resources（任意 URI scheme，含 `skill://`）；SEP-2640 skills；MCP Server instructions 去重注入；MCP Apps 界面 | [mcp](docs/tools/mcp.md) |
| `dynamic-runner` | `"dynamicCordisRunner"` | — | 插件目录 `.dock/plugins/<id>/` 的装载、快照、热换与失败回滚 | [cordis](docs/tools/cordis.md) |
| `tool-cordis` | → `"tools"` | `cordis_inspect` `cordis_plugin`（创造预设常驻） | 只读查看 + reload / disable 插件目录（对齐 DSH Plugin Manager） | [cordis](docs/tools/cordis.md) |
| `turn-cards` | `"turnCards"` | — | 插件挂在一轮回答下面的卡片（Rhai `host.card`，GUI `turn/cards/*`） | [PLUGIN-VIEWS](docs/PLUGIN-VIEWS.md#回答下面的卡片) |
| `hooks-bridge` | 挂流程钩子 | — | 跑 Dock / Claude Code / Codex 格式的 command hook（`/hooks` 看生效了哪些） | [HOOKS](docs/HOOKS.md) |
| `compact` | `"compact"` | — | Grok 会话压缩，85% 自动 | [compact](docs/tools/compact.md) |

浏览器工具：内置 MCP `browser`（`dock mcp browser`，crate `dock-browser`）。
公名 `mcp_browser__browser_*` 14 颗（含跑 Playwright 脚本的 `browser_js`），按会话分标签页，详见 [browser](docs/tools/browser.md)。

画布：内置 MCP App `canvas`（`dock mcp canvas` / 独立二进制 `dock-canvas-mcp`，crate `dock-mcp-apps`），按项目存的无限画板，手绘人物的表演、结构图谱和交互网页混排。
公名 9 颗：`mcp_canvas__canvas_read`（含 `find` 查找、`card` 读卡片）/ `canvas_edit`（含 `ops` 排版：align / distribute / layout / place / style / layer / group / fit_text / duplicate / graph）/ `canvas_graph` / `canvas_run_steps`（分场景边讲边演）/ `canvas_film`（出成带配音的 MP4 教程）/ `canvas_html` / `canvas_pages` / `canvas_library` / `canvas_guide`：多页 Tab、53 个手绘角色和 171 样物件（会动、有情绪、能说话）、48 个软件 Logo / 系统架构素材（`stamp`）、内联 SVG 图片 / LaTeX 公式 / 函数图像 / 饼图 / 坐标轴、带现成改法的版面提示、按字幕对时的回放（主持边走边画，可朗读、导出 MP4），以及 HTML 卡片（看板 / 图表 / 表格 / 原型，分版本、双层沙箱、`window.dock` 数据桥、离线 Chart.js、一键铺满面板，报错 / 被拦资源 / 用户改的数据交进模型上下文，截图和视频里画出页面），详见 [canvas](docs/tools/canvas.md)。

另见 [工具结果图](docs/tools/images.md)（多模态，`ToolResult.images`）。

**权限档位**：询问 / 智能授权 / 始终允许（每页一份，子代理可单独设）。智能授权下要过权限门的调用先过规则（`dock_guardrail::approval::rules`）：只读命令（含 `gh run` / `gh pr checks`、`docker ps` 这类查询）、项目里的编辑、记忆开着时全局 / 当前工作区的记忆笔记（见 [memory](docs/tools/memory.md)）直接放行；硬清单（sudo、rm -rf、碰 `~/.ssh` / `.env`、写项目外或 `.git` / `.dock`、改 shell 启动文件或 git 全局配置、解码 / 下载后直接交给 shell、git push --force、往外传文件、桌面操作、加载插件、建条件命令 / 监听项目外文件的定时任务、派任务到别的项目）一定问人；其余先由 Canonicalizer 抽出确定性信号，再交给判断模型给四维评估（操作风险、影响范围、授权匹配、判断可靠性 + 风险归因），最后由策略引擎按阈值裁：注入标记、编码执行、没让丢却要丢改动直接问人。判断模型**优先用 SystemOne 决策模型**（模型目录里 `api_backends = ["systemone"]` 的条目，`[approval] model` 选它；决策模型不出现在 `/model` 和对话的模型列表里）；默认的生成式模型（`[approval] model`，没配用这一页的模型）尤其带思考的很难稳定使用，只作保守兜底、不保证体验；它只看工具、参数、目录和用户的话（「继续」这类短指令补上前两句和当前目标），放行理由挂到工具卡上，说有风险或没判成就问人，细节见 [SMART-APPROVAL](docs/SMART-APPROVAL.md)。「始终允许 / 始终拒绝」过的照旧算数，只是定时任务那几轮（无人值守）里硬清单不吃「始终允许」；只读场景和插件要求的确认（严格请求）不吃智能授权。

**权限门**（询问 overlay）：`bash`（只读命令除外，任何档位都不问，见 [workspace](docs/tools/workspace.md)） `search_replace` `write_file` `scheduler_create`（带 `watch` 时单独记作 `scheduler_create:watch`，监听项目外的文件时记作 `scheduler_create:files`） `kill_task` `monitor` `cordis_plugin`（按插件及其钩子 / HTTP host 记「始终允许」） `project_task`（按项目记，键 `project_task:<项目目录>`） `mcp_browser__browser_js` `mcp_browser__browser_file_upload`，以及全部 `mcp_cua-driver__*`。 这一页开了 `/sandbox` 时见 [SANDBOX](docs/SANDBOX.md)。

**计划模式已删**（2026-12）：没有计划门、计划文件和 `enter_plan_mode` / `exit_plan_mode`。
想先看方案就直接跟模型说，或者派只读的 `plan` 子代理。
子代理找回所在那一页（画布、定时任务、MCP App 落盘位置）改走按页挂的 `"page"`（`session::page`）。

---

## 待做（已挂名、仍比 Grok 薄）

核心名字都已挂上。`workflow` 是 Rhai；`task` 走 Grok coordinator，child 仍是 dock isolate + `GrokStep`（无 worktree / MvpAgent）。补的时候改对应插件，不要新焊一层。

- `read_file`：文本 + 图片压缩多模态 + PDF（`pages` / `format=image|text`）+ PPTX DrawingML；无 ipynb / docx；**无单行长度帽**；binary gate 拦 docx 等（NUL / 扩展名）；技能 / 指令文件在 25k **token** 上限内整读（显式 offset/limit 仍窗口）
- `tool-images/` 与 `screenshots/` 没有清理，无限增长（`tool-output/` 已有，见 [workspace](docs/tools/workspace.md)）
- `web_search`：不是 xAI Responses API；结果是从 DuckDuckGo HTML 里扫出的**百分号编码**跳转链接，没有标题与摘要
- `task`：无 worktree / ACP / MCP pool；子代理共用父模型、父工具集与父工作目录
- `update_goal`：尚未自动 spawn Grok 的 goal plan writer / classifier / strategist
- MCP：`x-mcp-header` 自定义头未镜像
- `ask_user_question`：自由输入比 Grok 简单

---

## 明确不做

| 项 | 原因 |
|---|---|
| Grok 登录 / 账单 / 额度 / 分享 / marketplace | 账号产品。本会话 token 账本除外，见 [CLI.md](CLI.md) `/usage` |
| `image_gen` / `image_edit` / video gen / Imagine | 账号 + 生成；不要用 stub 占名 |
| voice、vim 模式、agent dashboard | 产品面，不是核心工具 |
| ExtraTools / `tools.mcp` 分发表 | 已废弃。MCP 和能力工具都 `register` 进 `"tools"` |
| path-dep 或修改 `grok-build/` | 只复制进 dock |
| 把新工具写进 `event_loop` / `agent-loop` | 违反一切皆插件 |

---

## 加一个工具时的检查

1. 是新插件、换现有插件，还是接到已有 named service / waterfall？
2. Grok 有没有现成实现可 `cp`？
3. `install_app` 是否 `plugin(...).wait()`？`install_fakes` 是否仍是 echo？
4. `Tools::specs()` 是否出现该名字？execute 是否走到 register 的 body？
5. 该挡权限 / 计划的是否进了 `acp.rs`？
6. 人要看见的 slash / overlay 是否记进 [CLI.md](CLI.md)？
7. 测试对着**当前树**断言 specs + 至少一条 execute，不要只 assert stub。
8. 细节写进 [docs/tools/](docs/tools/) 对应那份，本文件只留一句话 + 链接。
