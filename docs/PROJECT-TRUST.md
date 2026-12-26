# 项目自带的东西要点头

克隆来的仓库里可以带着 Dock 的配置，里面写的是「在本机跑什么命令、往哪儿连」，不一定是你写的。
所以第一次用之前都要用户同意，内容一改就重新问。用户目录（`~/.dock`）下的不问。

| 项目里的 | 它能做什么 | 什么时候问 | 记在 `$DOCK_HOME/` |
|---|---|---|---|
| `.dock/config.toml` | 起 MCP 服务器；把模型、记忆检索的请求连同密钥发到别处；换默认模型 | 打开项目时 | `project-trust.json` |
| `.dock/lsp.json` | 起语言服务器 | 打开项目时；没答过的，真要用到时再问 | `project-trust.json` |
| `.dock/hooks.json`、`.claude/settings.json`… | 跑 shell 命令 | 第一次有命令要跑时（[HOOKS.md](HOOKS.md)） | `hooks-trust.json` |
| `.dock/plugins/<id>/` | 以宿主权限跑代码 | 打开项目时（[tools/cordis.md](tools/cordis.md)） | `plugins-trust.json` |

预设、技能、工作流不在里面：它们只影响模型怎么做，真要跑命令还是过权限门。

## 规则

- **没点头就当文件不存在。** 拦在读的地方：`dock_base::config::catalog_paths()`、dock-lsp 的
  `load_servers()`。没点头之前，它盖不掉你自己的同名供应商、同名 MCP 服务器；点了头就和以前一样，
  项目的优先。
- **确认框里写全**：每条命令、每个网址都列，不设条数上限，长了滚动着看（终端是 PgUp / PgDn，选项
  一直看得见）。现在关着的 MCP 服务器也列：点了头，以后打开它不会再问。`config.toml` 里凡是网址
  都列，不管写在哪个键下；别的设置列出键名。密钥和环境变量只写名字，不写值。
- 换行、终端转义、改变文字方向这类看不见的字符写成看得见的样子，命令不能把后半截伪装成说明文字。
- 自动批准、「始终允许」都不替你点头。
- 拒了，这个进程里不再问。没理它就接着聊，请求撤回，下次再问，不会挡住后面真正的审批。
- 问着的时候文件又变了，那次点头不算。
- Dock 按你的操作改的不重新问：`/lsp` 写的 `lsp.json`、`/mcps` 里的开关。原来就没点过头的，
  这么改一笔也不算点头。
- 只写了 `[browser]`、`[disabled_mcp_tools]`、`[memory] enabled` 的 `config.toml` 不问。`[memory]` 的
  别的键要问（`auto_deposit` 每轮在后台调模型，`embedding` 往外发）。以后新加的键默认要问。
- 在主目录里启动时，项目的 `.dock/` 就是你自己的 `~/.dock/`，不问。
- 隔离工作树里的 `lsp.json` 和原项目点过头的那份一模一样，就不再问。

## 给写代码的人

- 记录、指纹、判断：`dock_base::trust`。问用户：dock-spine 的 `host/project_trust.rs`。
- 新加一种「项目自带、会跑命令或往外连」的文件：读的地方用 `trust::allowed(path)` 拦，
  `confirm_project` 里加一条问，这张表加一行。
