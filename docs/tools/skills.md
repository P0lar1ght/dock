# 技能

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `skills`

- **ctx**：`"skills"`
- **模型工具**：—

发现 `SKILL.md`（`$DOCK_HOME/bundled/skills/` 内置 < `~/.agents/skills/` 共享 < `{cwd}/skills/` < `~/.dock/skills/` < `{cwd}/.agents/skills/` < `{cwd}/.dock/skills/`，后者同名覆盖；内置是编译期嵌入、启动物化到 bundled 缓存的**产品自带**技能——只有一份 `dock-harness`：Dock 的实现、用法、配置和扩展手册（`workflow` 工具、`task` 名册提示、`cordis_*` 工具的描述都指着它，装了 dock 就得有）；通用技能放仓库 `skills/`，不进二进制）。frontmatter：`name`（出厂技能须合法且与目录同名；运行时非法或缺省即回退目录名，仍非法则丢弃该技能）`description`（出厂技能必填 ≤1024 字节；运行时缺省取正文首行、再用 name；超长按字符边界截断）`aliases`（用户斜杠的别名：各登记一条 `/<别名>`，`Skills::get` 真名找不到再按别名找；不进目录，撞内置命令或别的技能真名就让出）`license` `when-to-use` `paths` `user-invocable`（缺省 true）`disable-model-invocation`（缺省 false）。`license` 只在 `/skills` overlay 的路径行展示。目录走历史 `<system-reminder>`（`agent/step-start` 槽位 `ORDER_STEP_START_SKILLS=11`，`preamble` 条目（`refresh: changed`）；窗口 token ×4 ×**3%**；预算与渲染规则与工作流共用 `src/prompt/listing.rs`：放不下先把所有说明一起缩短，再只留名字，最后才从后面少列；离项目近的排前面），不再登记系统提示段。两道门（`listing::wants_listing`）：**只有主会话拿这一段**，子代理要在 `agents/<type>.yml` 写 `listings: true` 才带（内置只有 `general-purpose` 打开）；且 **header 点名的 `skill` 必须对本会话可见**（在当前预设 allowlist 里且已注册），否则整段不发——`warden` 主代理没有 `skill`，给了也只是诱导一次必然被 allowlist 挡回的调用。`agent/pre-step` 把用户气泡 `/name args` 注入 `SystemReminder`。带 `paths:` 的技能渐进披露：匹配文件被触碰前不进 listing，`tools/execute` 触碰后激活并 `SystemReminder` 通告（listing 首帧冻结不回写，与 Grok 同款）。`tools/execute` 路径靠近 skills 目录时中途发现。`user-invocable` 技能登记成 slash extras（不可盖命令表里的命令）；另登记 `/skills` overlay。fail-open

内置技能：`dock-harness`（别名 `dock`，用户敲 `/dock …` 或 `/dock-harness …`）。它由原来的 `dock-guide`、`dock-config`、`create-workflow`、`create-agent-preset`、`cordis-plugin-development` 合成：`SKILL.md` 只做路由和共同规矩，`references/` 按需读（architecture / usage / config / presets / subagents / workflows / plugins + plugins/* / skills），`examples/plugins/` 是能真跑的插件例子，`scripts/` 是 `dock-env.sh`（只读环境快照）、`scaffold.py`（骨架，不覆盖）、`check.sh`（调 `$DOCK_BIN check`）。
- 物化按内容比对：二进制里的正文变了就重写，表里没有的旧文件删掉（升级后不会留旧版，旧的五份目录也会被清掉）。
- 技能可以带附属文件（`references/`、`examples/`、`scripts/`），全部登记在 `builtin.rs` 的表里。
- Dock 给模型跑的命令都带 `DOCK_BIN`（Dock 自己这个二进制，`tools::jobs::set_dock_bin`），技能脚本靠它调 `dock check`。

`{cwd}` 是**正在跑的那个会话**的工作目录（桌面 GUI 每个会话一个项目），按目录各存一份目录：
- 不在任何一轮里（启动时）才是进程 cwd；TUI 行为不变。
- 目录 reminder（自带插件 `listings` 读视图 `skills` 排的前导条目）、`skill` 工具、`/name` 注入都按那一页的项目找；目录文本每个项目（× 预设的 `skills` 名单）各冻结一份（压缩抹掉旧副本后重注同一份）。
- 目录冻结之后才可用的技能（中途在磁盘上发现的、`paths:` 激活的）不重写目录：视图 `skills` 的 `added` 列出它们（同目录的写法），`listings` 下一步开头追加一条「新增技能」（条目 `skills.added`，尾部），只发模型看得到的历史里还没列过的。每一页各自知道（不只是动了文件的那一页）；压缩吃掉了就再补，激活的也补。一条增量守同一份预算，放不下的只留名字。
- `/name` 的正文写进**触发它的那一页**的会话，不写第 1 页。
- **共享目录** `~/.agents/skills`（[Agent Skills](https://agentskills.io/client-implementation/adding-skills-support) 的约定，Codex、Cursor 等都读）：默认就读、默认打开。排在内置之上、别的层之下，所以多出这一层不会换掉谁原来在用的同名技能。`DOCK_AGENTS_HOME` 可以另指。项目就是主目录时不和 `{cwd}/.agents/skills` 算两遍。扫描跳过 `.git` / `node_modules`，深 5 层、最多 2000 个目录。
- **装完不用重启**：开轮前、`slash/list`、`skill/list` 之前比一遍各层目录、每份 SKILL.md 和用户配置的修改时间（`Stamp`，只 `stat`），变了才重扫。只是多了技能的话冻结的目录不动，走「新增技能」增量；列过的少了或改了才作废重发。
- frontmatter 不是合法 YAML 时（多半是说明里带冒号没加引号），给顶层的值加上引号再试一次。
- **关掉的技能**（用户配置 `[skills] disabled`，记技能目录；桌面端 设置 › 技能 的开关写它）当作不存在：不进目录、不登记斜杠、`skill` 工具拒并说明是用户关的，agent 碰到它的文件也不会带回来。让位给低层同名的那份。`Skills::set_enabled` / `uninstall` 之后 `reload()`：扫过的项目全部重扫、斜杠重登，正在聊的会话下一步收到新目录（关到一个不剩时旧目录留在历史里，照着调会被拒）。
- **卸载**（`Skills::uninstall`）把整个技能目录移到系统废纸篓，不硬删；自带的不行，目录里套着别的技能的、SKILL.md 直接摆在扫描根的也不行。
- slash extras 是全局表：列所有扫过的项目里的技能（同名一条）；别的项目里 `/name` 当普通文字发。重扫先注销上一轮登记的（`Disposable` 丢掉不会注销）再登，`/skills` 列表和描述跟着更新。

## `tool-skills`

- **ctx**：→ `"tools"`（live `"skills"`）
- **模型工具**：`skill`

按需读 `SKILL.md` 正文（去 frontmatter）+ `$ARGUMENTS` / `$SKILL_DIR`。参数 `name` 必填、`args` 可选。返回 skill 信封和附属文件清单（技能目录绝对路径 + 往下两层的相对路径，最多 20 个），模型按需 `read_file`。`disable-model-invocation` 的技能不进 listing / 本工具，斜杠仍可用。带 `paths:` 的技能激活前本工具也拒载（提示 gated on paths），斜杠不受限。没 skill 目录时工具仍注册。`code` / `cordis` 允许名单含 `skill`。**常驻**：不在任何内置预设的 `on_demand_tools` 里——技能目录点名之后几乎每次都要调，按需只会让模型先 `search_tool` 白绕一圈（被点名本身不是常驻的理由，见 [agent-presets](agent-presets.md)）
