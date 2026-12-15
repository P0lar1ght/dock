# 工作区工程规约注入

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## 自带插件 `instructions`（+ 视图 `instructions`）

- **ctx**：自带 Rhai 插件 `instructions`（`dynamic_runner/builtin/instructions/source.rhai`）挂 `agent/step-start`；读、中和、截断在 Rust（`prompt/project_instructions.rs`），经视图 `host.view("instructions")` 交给脚本（`body`、`marker`、各层原文 `layers`）
- **模型工具**：—
- **换写法**：`~/.dock/plugins/instructions/` 放同名插件盖住它，或别的插件 `suppress: ["instructions"]` 后用 `layers` 自己拼

把工作区工程规约读进**历史里的 `<system-reminder>`**，**不进系统提示**：`~/.dock/AGENTS.md`（用户层）+ `{cwd}/AGENTS.md`（项目层，追加不覆盖）。`AGENTS.md` 是仓库内容（clone 陌生的仓库，那份文件就是陌生人写的），系统提示是 harness 自己的声音，所以它降级成「工作区提供的数据」：注入前按 Grok `neutralize_reminder_tags` 中和内容里的 `<system-reminder>` 与 `<agents>` 变体（大小写 / 带斜杠 / 带空格都算），来源标注（`## AGENTS.md`）由 harness 写、不被文件内容顶掉。槽位 5（脚本里定的），排在所有提醒最前——它是这一步的规则，其余提醒是在这些规则之下的催办。**一条判据覆盖四种情况**：渲染出来的规约与本会话历史里最近一份不一致才注入，认 `<system-reminder>`、`<agents>`、`# 工作区工程规约` 开头，正文包在 `<agents>` 里（会话开始 / 中途改文件 / 压缩吃掉旧副本 / `/resume` 回放旧版）。只追加、不原地改写，前缀一个字节不动。**放在哪**：走 `preamble` 条目（`refresh: changed`）——会话还没向模型发过请求时（新会话、新子代理的第一步）排在第一条用户消息**之前**，每个新会话的请求头因此逐字节相同、跨会话命中上游前缀缓存（排在用户消息之后时，前缀从用户消息那里就分叉，整份规约每个新会话都按未命中重付）；之后的注入（中途改文件、压缩后重注）一律追加在尾部。与长期记忆（`MEMORY.md`，order 7）同一套。预算窗口 token ×4 ×5%，**只管文件内容**（框架行必须完整，否则副本认不出来、标签闭合不上），超出从尾部按字符边界截断并附说明。**只读工作区根目录**，子目录嵌套 `AGENTS.md` 不读（优先级与预算都不好界定，要看用 `read_file`）。文件缺失 / 读失败 / 全空白都 fail-open（视图的 `body` 是 `null`，脚本不排条目）。子代理跑隔离 ctx，按**它自己的**历史与窗口判断该不该注（视图按循环挂的执行页取，去重由循环对照那一页的历史做）。`/context` 单列一行 **「工程规约」**，数是**实际注入的那份**，不是磁盘当前内容

三层，顺序固定、追加不覆盖：

- `~/.dock/AGENTS.md`：用户层规约（GUI「自定义指令」）。
- `~/.dock/USER.md`：关于用户（GUI「关于你」），标注 `## ~/.dock/USER.md（关于用户）`。
- `{cwd}/AGENTS.md`：项目层。
