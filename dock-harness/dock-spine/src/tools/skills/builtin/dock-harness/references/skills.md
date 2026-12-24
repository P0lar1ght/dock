# 写 Dock 技能

技能 = 一个目录 + `SKILL.md`：一套按需加载的做事方法或背景知识。要的是「保证照做」就不是技能，
是插件钩子（`plugins.md`）；要编排多个子代理就是工作流（`workflows.md`）。

## 流程

1. **问清楚**（`ask_user_question`）：它让 agent 学会什么、什么时候该用（用户会怎么说）、
   交付物长什么样、放项目还是全局、要不要带脚本。
2. **起草**：先给用户看 `SKILL.md` 全文和打算带的附属文件清单，点头再写。
3. **骨架**：`python3 $SKILL_DIR/scripts/scaffold.py skill <name> --scope project|user`。
4. **自测**：写完在会话里用一次——`/<name> <一句典型请求>`，看模型是否按它走；
   带了脚本就真跑一遍脚本。描述写得不够「推」，模型会不用它：把触发场景写进 `description`。
5. **汇报**：路径、怎么调用（`/<name>`，或模型自动用）、测到哪一步。

## 放哪（同名后面的覆盖前面的）

1. `$DOCK_HOME/bundled/skills/`：Dock 自带（本技能就在这儿，别改，升级会重写）
2. `~/.agents/skills/`：所有项目都能用，Codex、Cursor 等别的 agent 也读得到
3. `<项目>/skills/`
4. `~/.dock/skills/`：所有项目都能用，只给 Dock
5. `<项目>/.agents/skills/`：只给这个项目，别的 agent 也读得到
6. `<项目>/.dock/skills/`：只给这个项目、只给 Dock

目录名就是技能名：小写字母、数字、`-`，不以 `-` 开头结尾，不含 `--`，最长 64。

## `SKILL.md`

```markdown
---
name: release-notes
description: 按 Conventional Commits 整理两次发版之间的提交，生成中文发版说明。用户说「写发版说明 / 整理 changelog / 这版改了啥」时用；要发版、打 tag 之前也先用它。
aliases: [rn]
---

# 发版说明

（祈使句写步骤；说清为什么，而不是堆 MUST。附属文件写明什么时候读。）
```

| frontmatter | 说明 |
| --- | --- |
| `name` | 必填，和目录同名 |
| `description` | 必填，≤1024 字节。**模型只凭它决定用不用**：写做什么 + 什么时候用（用户的原话、场景），宁可「推」一点 |
| `aliases` | 用户斜杠的别名（`/rn` 等同 `/release-notes`），不进目录、不和别的技能真名抢 |
| `when-to-use` | 可选的补充触发说明 |
| `paths` | glob 列表：匹配的文件被碰过之后技能才进目录（渐进披露），用户 `/name` 不受限 |
| `user-invocable` | 默认 `true`：登记成 `/name` 斜杠 |
| `disable-model-invocation` | `true` = 只给用户手动 `/name` 用，不进目录、`skill` 工具加载不了 |
| `license` | 许可名或同目录的许可文件 |

正文里的占位符在加载时替换：
- `$ARGUMENTS`：用户 `/name` 后面那段话（模型经 `skill` 工具加载时是 `args`）。
- `$SKILL_DIR`：技能目录的绝对路径。引用附属文件一律写 `$SKILL_DIR/references/x.md`、
  `sh $SKILL_DIR/scripts/x.sh`，别写相对路径（cwd 是用户的项目，不是技能目录）。

## 渐进披露：三层

1. **名字 + 描述**：一直在技能目录提醒里（只有主会话有；子代理要 `listings: true`）。
2. **`SKILL.md` 正文**：用到时才加载。保持精简（几百行以内），放流程、硬约束、路由表。
3. **附属文件**：`references/`（按需 `read_file`）、`scripts/`（直接执行，不必读进上下文）、
   `assets/` / `examples/`（模板、样例）。正文里用一张表写清「做 X 时读 Y」。

`skill` 工具加载时会回附属文件清单（往下两层、最多 20 个），所以正文里点名的路径要写对。

## 脚本

- 同样的逻辑要反复写、或者确定性执行明显更可靠时才放脚本。
- 只用目标机器上一定有的：`sh`、`python3` 标准库；要 Dock 自己的能力就调 `$DOCK_BIN`
  （Dock 给模型跑的命令都带这个环境变量，指向 Dock 自己的二进制）。
- 脚本要能直接跑、出错讲清楚、默认不覆盖用户的文件。写完自己真跑一遍。
- 脚本也走 `bash` 的权限门；会改东西的步骤在 `SKILL.md` 里写明，让 agent 先问用户。

## 写得好的技能

- 只写改变决策的东西：模型本来就会的通用常识不写。
- 说为什么：理由比大写的 MUST 管用，模型能在没覆盖到的情况里举一反三。
- 什么时候要问用户写清楚（范围、覆盖、外部副作用、密钥）。
- 给一个完整的小例子胜过三段抽象描述。
