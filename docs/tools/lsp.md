# LSP

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

语言服务器做两件事：**改完代码自动报错**（默认开），和模型主动查的 `lsp` 工具（按需）。
引擎在 `dock-harness/dock-lsp`，接线在 dock-spine 的 `tools/lsp.rs`、`tools/lsp/feedback.rs`。

## 改完代码自动报错

`search_replace` / `write_file` 改完，语言服务器新报的错误在下一步采样前告诉模型：

```
# 代码检查
刚才的改动之后多出 1 个错误：
src/shape.ts:3 Type 'string' is not assignable to type 'number'.
还没改完就接着改，改错了就修。
```

- **没有错误时一个字都不说**，也不进系统提示（会作废前缀缓存）。
- **只说新的**：改之前就有的不算；说过的不再说；修好了再犯重新说；上面加了几行、错误跟着下移不算新的。
- 只报 error，一行一条，最多 5 条，其余只报数。
- 刚改的文件下一步就说。没改到的文件被牵连（改了签名、调用的地方没改），等模型要收尾时说一次，
  让它接着干；一轮最多拦两次。看得见的是最近读过、改过的文件；Go、Java 的服务器自己看整个项目。
- 改完才头一回打开的文件，里面的错分不清是本来就有还是刚牵连的：出错那行提到了你改过的名字，算这次
  的；没提到，当它本来就有。
- 改完才等，一般 0.1～0.5 秒，最多 1.5 秒。服务器还在起、还在建索引就不等，晚到的下一步再说。
- 子代理、分页各算各的账。项目目录外面的文件不管。

界面：桌面端一行「改完多出 N 个错误」，点开逐条看，点一条打开文件；终端是一张收起的卡。

**关掉**：侧栏「插件」→「Dock 自带」里停用「代码检查」（全关，也不会为它起服务器）；或者在 `lsp.json` 里给某一台写
`"diagnostics": false`（只关它，`lsp` 工具照用）。换说法、换条数：复制自带插件改
（[HARNESS-POLICY.md](../HARNESS-POLICY.md)）。

分工：Rust 收集和比对，摆在只读视图 `diagnostics` 里；说不说、怎么说是自带 Rhai 插件
`dynamic_runner/builtin/diagnostics/`。

## 支持的语言

命令在 PATH 上、从被改的文件往上到项目根之间有标志文件，就自动认出来，不用配置。
**改到或查到哪种文件，才起管它的那一台。**

| 语言 | 命令 | 标志 | 怎么装 |
|---|---|---|---|
| Rust | `rust-analyzer` | `Cargo.toml` | `rustup component add rust-analyzer` |
| TypeScript / JavaScript | `typescript-language-server` | `package.json` / `tsconfig.json` / `jsconfig.json` | `npm i -g typescript-language-server typescript` |
| Python | `pyright-langserver` | `pyproject.toml` / `setup.py` / `requirements.txt` / `pyrightconfig.json` | `npm i -g pyright` |
| Go | `gopls` | `go.mod` / `go.work` | `go install golang.org/x/tools/gopls@latest` |
| Java | `jdtls` | `pom.xml` / `build.gradle(.kts)` | `brew install jdtls` |
| Kotlin | `kotlin-lsp` | 同 Java | 见 Kotlin/kotlin-lsp |
| C / C++ | `clangd` | `compile_commands.json`（或在 `build/` 里）/ `compile_flags.txt` / `.clangd` | macOS 随 Xcode 命令行工具 |
| Swift | `sourcekit-lsp` | `Package.swift` / `buildServer.json` | 随 Xcode |
| C# | `csharp-ls` | `*.sln` / `*.slnx` / `*.csproj` | `dotnet tool install -g csharp-ls` |
| PHP | `intelephense` | `composer.json` | `npm i -g intelephense` |
| Ruby | `ruby-lsp` | `Gemfile` / `*.gemspec` | `gem install ruby-lsp` |
| Lua | `lua-language-server` | `.luarc.json(c)` / `*.rockspec` | `brew install lua-language-server` |
| Dart | `dart` | `pubspec.yaml` | 随 Dart / Flutter SDK |

- 2026-12 用真服务器跑通过：Rust、TypeScript、Python、Go、Java、C、C++、Swift、C#、PHP、Lua。
  Kotlin、Ruby、Dart 照文档配的，没有实测。
- C / C++ 只有 `CMakeLists.txt` 或 `Makefile` 不算：没有编译数据库，clangd 找不到头文件，满屏假错误。
  CMake 加 `-DCMAKE_EXPORT_COMPILE_COMMANDS=ON` 就有了。
- **Rust 不在后台跑 `cargo check`**：它会和模型自己的 cargo 抢 `target` 的锁。换成 rust-analyzer
  自己的检查，几毫秒一次；没有这个函数 / 方法 / 字段 / 导入、类型不对、trait 不满足都认得出，借用检查
  不行。想要完整的 rustc 检查，在 `lsp.json` 里写
  `"initializationOptions": { "checkOnSave": true, "cargo": { "targetDir": true } }`。

## `lsp` 工具

- **ctx**：`"lsp"` + `"tools"`，`register_deferred`
- 跳到定义、找引用、悬停、找实现、文件符号、按名字搜符号。相对路径按调用方会话的 cwd 展开。
- 服务器还在加载项目时，查不到不当真：等它看完再答，最多 15 秒；还没完就说明还在加载，不说「没有」。
- 没服务器时 fail-open：工具仍注册，调用返回配置说明。

## 服务器怎么起、怎么停

- **按项目根各一份**（`LspHub::for_root`，根是调用方会话的 cwd），服务器在项目目录里跑。
- 起一台不挡别的语言。起不来的 5 分钟后再试；`/lsp` 写完配置后马上可以再试。
- 10 分钟没用到就停，下次用到再起。所有项目加起来最多同时开 6 台。
  大项目上很吃内存：rust-analyzer 看 Dock 自己要 5 GB、一分钟才建完索引。
- 被命令改过的文件（`sed`、`cargo fmt`、切分支）会按盘上最新的重新送。

## 配置

`~/.dock/lsp.json` 或项目 `.dock/lsp.json`（项目盖用户；也可 `{ "lspServers": { … } }`）。写了的在前，
没写到的语言照上表自动认。跟着仓库来的 `.dock/lsp.json` 第一次用之前要点头，没点头就当没有
（[PROJECT-TRUST.md](../PROJECT-TRUST.md)）；`/lsp` 自己写的不用。`/lsp` 把缺的服务器写进项目配置，`/lsp user` 写进用户配置，都不覆盖已有条目。

```json
{
  "rust-analyzer": {
    "command": "rust-analyzer",
    "extensionToLanguage": { ".rs": "rust" },
    "diagnostics": false
  }
}
```

别的键：`args`、`env`、`initializationOptions`、`settings`、`workspaceFolder`、`startupTimeout`（毫秒）、
`transport`（`stdio` / `socket`）、`restartOnCrash`、`maxRestarts`。
