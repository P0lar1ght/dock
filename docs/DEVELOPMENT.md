# 开发

给人类和 agent 的同一份操作手册。硬规则在根 [AGENTS.md](../AGENTS.md)；架构在 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 环境

| 需要 | 版本 | 说明 |
|---|---|---|
| rustc / cargo | **1.94+** | 由根 `Cargo.toml` 的 `[workspace.package].rust-version = "1.94"` 声明，第一方 crate 用 `rust-version.workspace = true` 继承（`vendor/` 与 `dock-surfaces/dock-render/third_party/` 冻结副本不继承）。`README.md` 的 badge 与「快速开始」同步声明（原文：`dock-gateway` 在 1.85 编不过）。用旧工具链编不过就升到 1.94+，不要改写法去迁就旧编译器。`Context::new()` 需要 tokio runtime |
| Node / npm | **>= 18** | 只给 `embed-sdk/`（`package.json` 的 `engines.node`） |
| 模型端点 | — | `~/.dock/config.toml` 或项目 `.dock/config.toml`，样例 `config.toml.example` |

没有可用模型时 spine 走 echo，TUI 仍能起。

## 第一次跑起来

```bash
git status -sb                 # 当前分支与未提交改动
cargo run -p dock-cli        # 全屏接管终端
cargo run -p dock-cli -- --resume        # 恢复本 cwd 最近一次会话
cargo run -p dock-cli -- --resume <id>   # 指定会话
cargo run -p dock-cli -- serve --origin tauri://localhost   # 无头：给桌面 GUI 当子进程（stdout 出 JSON 行）
cargo run -p dock-cli -- --help
```

配置读取顺序：`~/.dock/config.toml` → 项目 `.dock/config.toml`（后者覆盖）。对话落盘在 `$DOCK_HOME/sessions/<cwd-key>/<id>/`（`meta.json` + `chat_history.jsonl`）。

| 环境变量 | 作用 |
|---|---|
| `DOCK_HOME` | 用户配置目录，默认 `~/.dock` |
| `DOCK_AGENTS_HOME` | 各家 agent 共用的目录，默认 `~/.agents`（读它的 `skills/`）。不跟着 `DOCK_HOME` 走；跑隔离环境、测试时要一起另指（`test_env` 换 `DOCK_HOME` 时自动带上） |
| `DOCK_BUNDLED_DIR` | 开发用，不写进二进制。指到**自己这份克隆**里的 `dock-harness/dock-spine/src/tools/dynamic_runner/builtin`，写成绝对路径（相对路径按进程当前目录解析；桌面端拉起的 `dock serve` 当前目录通常不是 Dock 仓库）。每次扫插件根，同名 `source.rhai` 用这个目录盖住编译进二进制的那份（`plugin.toml` 已经有就不重写，停用留得住）；目录里多出来的合法插件一并物化。改完 `cordis_plugin reload <id>` 即生效，不用重编，也不用复制到 `~/.dock/plugins` 再抄回来。没设、为空、不是目录或读失败时，仍用二进制里的那份。不改 Dock 源码就不要设：换策略用 `~/.dock/plugins/<id>/` 盖住自带插件 |
| `DOCK_MODEL` | 覆盖 `[models].default` |
| `DOCK_API_KEY` / `DOCK_API_BASE` | 覆盖当前模型的 key / base URL |
| `DOCK_GATEWAY_BIND` | 回环网关首选地址，默认 `127.0.0.1:18991`；占用则换下一个端口 |
| `DOCK_CACHE_DEBUG` | 默认关。`1` / `on` / `true` 写 `$DOCK_HOME/scratch/cache-debug.log`，设成路径则写到该路径。把每次 LLM 请求与同一会话上一次逐条比对，第一处不同报下标与字节偏移，并把上游 read / write / miss 贴在同一条记录下；走订阅通道的请求多一行「路由」（带了哪些会话头、有没有回传 turn-state）（**日志含对话片段**，只在本机调试用） |

不要把 `.dock/config.toml`、API key、`.env` 提交进仓库。

## 命令

```bash
# 构建与运行
cargo build -p dock-cli
cargo run -p dock-cli

# 测试：默认回归集合（推荐 nextest，见下「构建速度」第 4 条）
cargo nextest run -p dock-spine -p dock-tui -p dock-cli -p dock-gateway -p dock-memory -p dock-browser -p dock-mcp-apps -p dock-mcp -p dock-lsp -p dock-web -p dock-sandbox -p dock-base -p dock-auth -p dock-guardrail -p dock-llm -p dock-tts -p dock-scripting -p dock-workflow -p dock-triggers
cargo test -p dock-spine -p dock-tui -p dock-cli -p dock-gateway -p dock-memory -p dock-browser -p dock-mcp-apps -p dock-mcp -p dock-lsp -p dock-web -p dock-sandbox -p dock-base -p dock-auth -p dock-guardrail -p dock-llm -p dock-tts -p dock-scripting -p dock-workflow -p dock-triggers   # 没装 nextest 时
cargo test -p cordis                      # 内核（目录 dock-bus/cordis/，包名 cordis）
cargo test -p dock-markdown             # markdown 渲染

# 单文件 / 单测
cargo test -p dock-tui --test dispatch
cargo test -p dock-spine --test round -- install_app_registers
cargo test -p dock-spine --test dynamic -- <test_name>
cargo test -p dock-spine --test subagents
cargo test -p dock-gateway --test gateway

# lint / 格式
cargo fmt --check -p cordis -p dock-spine -p dock-tui -p dock-gateway -p dock-cli -p dock-markdown -p xai-grok-mermaid -p dock-memory
cargo clippy -p dock-spine -p dock-memory --all-targets --no-deps -- -D warnings
```

注意事项，都是当前仓库的真实状态：

- 第一方 crate 已 rustfmt-clean，CI 会跑上面的格式门禁。**不要对 `vendor/` 或 `dock-surfaces/dock-render/third_party/` 跑 rustfmt**（冻结副本；`vendor/` 见 [vendor/AGENTS.md](../vendor/AGENTS.md)）。
- 第一方 crate 的 clippy 已清零，`-D warnings` 是 CI 门禁。命令要带 **`--no-deps`**：workspace 成员里有 `vendor/` / `dock-surfaces/dock-render/third_party/` 冻结副本，不带就会被一起 lint，然后被上游既有 warning 打红。新增代码要么真消掉 warning，要么在那一处 `#[allow(clippy::…)]` 并写清理由 —— 不要往 workspace 级 lint 配置里塞 allow。
- `too_many_arguments` / `large_enum_variant` / `result_large_err` 这类是设计取舍，仓库当前一律**逐处 allow + 理由注释**，不动签名；要抽结构体或 boxing 就单独提 PR。
- 改行为只跑对应 crate，不要动辄全量。不要为了跑测试切 `--release`。
- `install_fakes` 保持 echo（`dock-harness/dock-spine/tests/round.rs` 期望 `echoed: hello`）；测试默认不配 `mcp_servers`，`mcp_client` 仍挂载并 fail-open，不要改成默认连接。
- `vendor/` 与 `dock-surfaces/dock-render/third_party/` 里的 crate 是冻结副本，测试不过就当已知边界上报，不要就地改（`vendor/` 见 [vendor/AGENTS.md](../vendor/AGENTS.md)）。
- `dock-spine` 的测试改进程级 env / cwd 必须走 `crate::test_env::scoped()`（单一进程锁 + drop 还原）。不要各模块自建 `static Mutex`，私锁之间不互斥，正是并行随机红的成因。

## 构建速度

等的多半不是测试本身，是**重编与重链**，以及测试之间排队（全进程锁、系统服务）。四条实测有效的：

**1. 给 clippy 单独的 target 目录。** clippy 走 `RUSTC_WORKSPACE_WRAPPER`，指纹里的 `rustc` 哈希和 `cargo test` 不是一个值——**在同一个 target 里 `clippy` 与 `test` 来回切，每切一次都把 200MB 的 rlib 重编一遍**。分开就是两份常热缓存：

```bash
CARGO_TARGET_DIR=target/clippy cargo clippy -p dock-spine --all-targets --no-deps -- -D warnings
```

**2. 迭代时别跑全量。** 改哪块跑哪块，全量留到提交前一次：

```bash
cargo test -p dock-spine --lib project_instructions   # 只跑这一个模块的单测
cargo test -p dock-spine --test instructions          # 只链这一个集成二进制
```

`dock-spine` 有 5 个集成测试文件 = 5 个上百 MB 的可执行文件，全量测要挨个链一遍。

**3. `[profile.dev] debug = "line-tables-only"`**（已在根 `Cargo.toml`）。调试信息原本占产物的绝大头。backtrace 的「文件:行」还在，测试和 panic 定位不受影响；要用 lldb 看局部变量就跑 `--profile dev-debug`。

**4. 用 cargo-nextest 跑测试**（`cargo install cargo-nextest --locked`，配置在 `.config/nextest.toml`）。
本机实测（14 核、编译已热）：默认回归集合 `cargo test` 190 秒，nextest 28–33 秒。
- 每条测试一个进程：`test_env::scoped()` 那把全进程锁不再把上百条用例排成一队。
- 各测试二进制一起并行，不是一个跑完再下一个。
- 一条测试超过 2 分钟没完就被杀掉、按失败报出名字，不会把整轮回归挂住。
- setup 脚本给测试进程设 `DOCK_TEST_NO_PROXY=1`：建 HTTP 客户端不去问 macOS 的 configd
  要系统代理（见 `dock_base::http`）。不设的话十几个进程一起排队，一条用例白等 5 秒以上。
- 不重试：偶发失败要查清楚，不靠重跑掩盖。
- 这几个 crate 都没有文档测试（`cargo test --doc` 全是 0 条），nextest 不跑文档测试不会漏。

**测试里建 HTTP 客户端**用 `dock_base::http::client_builder()`（spine 内是 `crate::net::client_builder()`），
不要直接 `reqwest::Client::new()`：前者在测试进程里不读系统代理，后者每次都要找 configd。

**target 为什么会涨到上百 GB**（本仓库见过 254 GiB），两个来源：

- **每次重编漏一套 `.o`**（大头，只在 macOS）。dev 默认的 `split-debuginfo = "unpacked"` 把测试 / 二进制的 `.o` 留在 `deps`，
  rustc 每次编译换新文件名，旧的从不删。`.cargo/config.toml` 已设成 `"off"`，不再留。代价是 backtrace 里
  正在编的那个测试 / 二进制自己的帧没有行号；要完整符号用 `--profile dev-debug`。
- **旧变体**。换分支、worktree、`-p` 组合都会编出新哈希的一套，cargo 不删旧的。用脚本清：

```bash
scripts/clean-target.py --dry-run     # 看能清多少
scripts/clean-target.py               # 清 3 天没重编过的第一方产物和 incremental（--days N 改天数）
```

第三方依赖和 `target/debug/dock` 不动；有 cargo / rustc 在跑就跳过。改 `[profile.*]` 或换工具链会让**所有** crate 的指纹失效（依赖也算），那时直接 `cargo clean`。

## CI

验证流程只有一份：`.github/workflows/verify.yml`（`workflow_call`），结构参照 openai/codex。
- `ci.yml`：PR 调快速档（`full: false`），push 到 `main` 调完整档（`full: true`）。
- `release.yml`：`v*` tag 调完整档，过了才构建产物。

`verify.yml` 的 job（快速档按改动区域起，完整档全起）：
- `changes`：`dorny/paths-filter` 判断碰了哪些区域（完整档不看，当作全碰了）。
- `lint`：fmt + clippy。和测试**并行**。
- `rust-tests`：默认回归集合 8 个 crate，**一次** `cargo nextest run --profile ci`。
- `gui`：`dock-gui` 的 `npm run build`（`tsc && vite build`）。
- `sdk`：`embed-sdk` 的 `npm test` + `npm run build`。
- `dock-core`：`npm test` + `npm run typecheck`。
- `rust-full`（只完整档）：内核 `cordis`、`dock-markdown`、`xai-grok-mermaid` 的测试。
- `macos`（只完整档）：macOS 上整组回归，`DOCK_SANDBOX_REQUIRE=1`（Seatbelt）。
- `required`：汇总门禁。任何 job 失败就失败；没碰的区域按跳过算过。
  分支保护只需要要求这一个检查：「CI / required」。

区域与路径（`verify.yml` 自己改了，所有区域都跑）：
- Rust：`**/*.rs`、`**/*.sbpl`、`**/Cargo.toml`、`Cargo.lock`、`rust-toolchain*`、`.cargo/**`、
  `.config/nextest.toml`、`install.sh`、`ci.yml`。
- GUI：`dock-gui/**`、`dock-core/**`（GUI 依赖 dock-core）。
- SDK：`embed-sdk/**`。dock-core：`dock-core/**`。
- 只改文档（`*.md` 等）时什么都不跑，`required` 直接过。

为什么这样排（2026-12 实测，一次 12 分钟的 PR 运行）：
- 时间几乎全在编译，真正跑测试不到 2 分钟。
- 以前按 crate 分四步各跑 `cargo test -p …`：每步 -p 组合不同、依赖 feature 合并结果不同，
  ring / rustls / reqwest / dock-spine 每步重编一遍。所以现在全部 -p 一次传给 nextest。
- 也因此 Rust 内部**不按 crate 再切**：几乎都依赖 dock-spine；只编一部分会换一套 feature、
  对不上 main 的缓存，反而更慢。
- `DOCK_SANDBOX_REQUIRE=1` 只有 spine 和 dock-sandbox 的用例读，对整组设上不改语义。
- rust-cache 只在 `main` 上存（`save-if`）：PR 各存一份 1.5GB 会把仓库 10GB 的缓存挤满、
  淘汰掉 main 那份。PR 和发版照样读 main 的缓存。
- Rust 测试 job 设 `CARGO_PROFILE_{DEV,TEST}_DEBUG=0`：测试二进制不带调试信息，链接和缓存都快。
- macOS 整组只在合并后跑：configd、FSEvents、Security.framework、Seatbelt 这些路径只有 macOS 有，
  但编译慢，放进 PR 会拖慢每一个 PR（同 openai/codex：重的放 postmerge）。

有 Rust 改动时本地等价于：

```bash
cargo fmt --check -p cordis -p dock-base -p dock-auth -p dock-guardrail -p dock-llm -p dock-tts -p dock-spine -p dock-scripting -p dock-workflow -p dock-triggers -p dock-tui -p dock-gateway -p dock-cli -p dock-markdown -p xai-grok-mermaid -p dock-memory -p dock-browser -p dock-mcp-apps -p dock-mcp -p dock-lsp -p dock-web -p dock-sandbox
cargo clippy --locked -p cordis -p dock-base -p dock-auth -p dock-guardrail -p dock-llm -p dock-tts -p dock-spine -p dock-scripting -p dock-workflow -p dock-triggers -p dock-tui -p dock-gateway -p dock-cli -p dock-markdown -p xai-grok-mermaid -p dock-memory -p dock-browser -p dock-mcp-apps -p dock-mcp -p dock-lsp -p dock-web -p dock-sandbox --all-targets --no-deps -- -D warnings
DOCK_SANDBOX_REQUIRE=1 cargo nextest run --locked --profile ci -p dock-spine -p dock-tui -p dock-cli -p dock-gateway -p dock-memory -p dock-browser -p dock-mcp-apps -p dock-mcp -p dock-lsp -p dock-web -p dock-sandbox -p dock-base -p dock-auth -p dock-guardrail -p dock-llm -p dock-tts -p dock-scripting -p dock-workflow -p dock-triggers
cargo nextest run --locked --profile ci -p cordis -p dock-markdown -p xai-grok-mermaid   # 完整档另加
```

前端：

```bash
cd dock-core && npm ci && npm test && npm run typecheck
cd dock-gui && npm ci && npm run build
cd embed-sdk && npm ci && npm test && npm run build
```

工具链下限由 `[workspace.package].rust-version` 兜底；CI / release 钉 `1.94.0`（对齐 live xai-org/grok-build `rust-toolchain.toml`）。本地用 rustup 的 1.94+ 即可。代理环境要放行回环地址（见上文 `no_proxy`）。

改 workflow 后先本地校验：

```bash
actionlint .github/workflows/ci.yml .github/workflows/verify.yml .github/workflows/release.yml
```

`env` 的 key 大小写不敏感，`no_proxy` 与 `NO_PROXY` 同时写会被判重复 key，workflow 整体解析失败。

CI 不跑的：

- 标了 `#[ignore]` 的用例：`dock-integrations/dock-browser/tests/real_chrome.rs` 里 5 个要真实 Chrome 的冒烟。
  - 页面文本与快照随 Chrome 版本、界面语言变化，所以 CI 不跑。
  - 要跑就本地跑：

  ```bash
  cargo test -p dock-browser --test real_chrome -- --ignored --test-threads=1   # 全跑，需要装 Chrome
  cargo test -p dock-browser --test real_chrome -- p1_ --ignored                # 单个
  ```

- `embed-sdk` 的 js 检查：类型检查 `npm run build:types`，单测 `npm test`（`node:test`）；没有 lint。

spine 测试怎么隔离进程级 env：多个模块会临时改 `DOCK_HOME` 与当前目录做隔离，而这两个都是进程级全局。模块各持一把私有锁时锁与锁之间不互斥，表现为 `session_persist::tests` 与 `skills::tests` 随机红。仓库统一用 `dock-harness/dock-spine/src/test_env.rs` 的 `scoped()`：

```rust
let _home = crate::test_env::scoped().home();                  // 临时 DOCK_HOME
let _cwd = crate::test_env::scoped().cwd(dir.path());          // 切 cwd
let _env = crate::test_env::scoped().set("CHROME_PATH", "/x"); // 设 / 删单个变量
```

一次 `scoped()` 只拿一把锁，所以不要嵌套调用（会自锁）。集成测试用不到 crate 私有模块，`tests/round.rs` 里自带同一把文件级锁。

## 发布

`.github/workflows/release.yml` 在 `v*` tag 上跑：`version` job 校验 tag 与
`[workspace.package].version` 一致，`verify` 跑 `verify.yml` 的完整档（同 CI 在 main 上那一份），再矩阵构建三个平台（macOS Apple Silicon + Linux x86_64/aarch64），最后把 `dock-<target>.tar.gz` 与
`<...>.sha256` 挂到同名 Release（`gh release create --generate-notes`）。`install.sh` 只认这套
产物名与 `tar` 里的 `dock` 二进制，改任意一边都要同步另一边。

| target | 构建机 |
|---|---|
| `aarch64-apple-darwin` | `macos-15`（只发 Apple Silicon；不发 Intel Mac） |
| `x86_64-unknown-linux-gnu` | `ubuntu-24.04` |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` |

Windows 未做适配验证，不发。Intel Mac（`x86_64-apple-darwin`）自 `0.3.0-rc.2` 起不再发预编译产物。

两个 Linux 目标必须钉在同一档 Ubuntu：产物动态链 glibc，构建机的 glibc 就是运行下限
（24.04 是 2.39），一高一低会出现「同一台发行版 x86_64 能跑、arm64 报 `GLIBC_2.38 not
found`」。同理，`dock-spine` 的 reqwest 走 `default-tls`（Linux 上即 OpenSSL），产物动态链
`libssl.so.3` / `libcrypto.so.3`，OpenSSL 1.1 的发行版跑不起来。要放宽这两条下限得换静态方案
（musl 目标，或 spine 改 `rustls-tls`），0.1.0 先按已知限制记在 `CHANGELOG.md`。

### 版本号

遵循[语义化版本 2.0.0](https://semver.org/lang/zh-CN/)。tag 只有两种形状，`release.yml` 的
`version` job 会拦掉其它写法：

| 种类 | tag | 例子 |
|---|---|---|
| 正式版 | `vX.Y.Z` | `v0.3.0` |
| 预发布 | `vX.Y.Z-{alpha\|beta\|rc}.N` | `v0.3.0-alpha.1`、`v0.3.0-rc.2` |

- `X.Y.Z` 不带前导零；`Cargo.toml` 里的版本写同一串但不带 `v`（`0.3.0-rc.1`）。
- 预发布标识只用小写 `alpha`（功能未齐）/ `beta`（功能齐、公开测试）/ `rc`（发布候选，
  没问题就原样转正），后面**必须**带 `.N`：写成 `rc1` / `rc10` 会按字典序比，`rc10` 排在
  `rc2` 前面。`N` 从 1 起；不用 `+build` 元数据。
- 先后顺序：`0.3.0-alpha.1 < 0.3.0-beta.1 < 0.3.0-rc.1 < 0.3.0-rc.2 < 0.3.0-rc.10 < 0.3.0`。
  **同一个 `X.Y.Z` 的预发布比正式版旧**；`dock upgrade` 按这个顺序判断要不要升。
- 带 `-` 的 tag 由 workflow 自动标成 GitHub prerelease：不进 `latest`，stable 通道
  （`install.sh`、`dock upgrade`）看不到它，只有 `DOCK_CHANNEL=pre` 会装。不要在 Release
  页面手动取消这个勾，否则 rc 会推给所有用户。
- rc 不在 `CHANGELOG.md` 单开一节：改动留在 `[Unreleased]`，正式版发布时统一归档。

发版步骤：

1. 改根 `Cargo.toml` 的 `[workspace.package].version` —— 第一方 crate 全是
   `version.workspace = true`，一处生效。正式版同步 `CHANGELOG.md`（把 `[Unreleased]` 归档
   成新版本一节）。
2. 本地跑默认回归集合与格式门禁。
3. `git tag v0.x.y && git push origin v0.x.y`，剩下的交给 workflow。
   预发布同理：`version = "0.3.0-rc.1"` + `git tag v0.3.0-rc.1`；转正时版本改成 `0.3.0`
   再打 `v0.3.0`。

本地校验与干跑：

```bash
actionlint .github/workflows/release.yml .github/workflows/verify.yml .github/workflows/ci.yml
shellcheck install.sh

# 安装脚本干跑：把产物与 .sha256 放进一个目录，让它当 Release 用
mkdir -p /tmp/rel
tar -czf /tmp/rel/dock-aarch64-apple-darwin.tar.gz -C target/release dock
(cd /tmp/rel && shasum -a 256 dock-aarch64-apple-darwin.tar.gz > dock-aarch64-apple-darwin.tar.gz.sha256)
DOCK_BASE_URL=file:///tmp/rel DOCK_INSTALL_DIR=/tmp/dockbin DOCK_HOME=/tmp/dockhome sh install.sh
# 跳过 init：DOCK_SKIP_INIT=1 …

# 子命令自测（临时 DOCK_HOME，勿碰真实 ~/.dock）
DOCK_HOME=/tmp/dockhome cargo run -p dock-cli -- init
DOCK_HOME=/tmp/dockhome cargo run -p dock-cli -- doctor
DOCK_UPGRADE_REMOTE_VERSION=v9.9.9 cargo run -p dock-cli -- upgrade --check

# pre 无 prerelease → 必须非 0（用假 releases JSON，不触网）
DOCK_CHANNEL=pre DOCK_UPGRADE_RELEASES_JSON='[{"tag_name":"v0.2.1","prerelease":false}]' \
  cargo run -p dock-cli -- upgrade --check
```

`dock upgrade` 与 `install.sh` 共用原子替换语义；有其它 dock 进程或 `$DOCK_HOME` 下有被持有的锁时需 `--force`。
`DOCK_CHANNEL=pre` 时必须有 GitHub prerelease，否则硬失败（不回落正式版）。「进行中」= 其它 dock 进程 + `$DOCK_HOME` 下正被持有的 `*.lock`（只看锁、不看文件在不在）；`dock update` 只检查，升级用 `dock upgrade`。

macOS 产物未签名 / 未公证，Gatekeeper 会拦首次运行；`install.sh` 检测到 quarantine 标记时打印
一次 `xattr -d com.apple.quarantine`，不替用户改（要彻底解决得上 Apple 开发者账号做签名 + 公证）。

## 浏览器 SDK

```bash
cd embed-sdk
npm ci                 # 有 package-lock.json，用 ci 而不是 install
npm run build          # clean + tsc -b + vite build + standalone bundle
npm run dev:host       # 宿主页调试，127.0.0.1:19080/examples/inject/
npm run build:types    # 只出 .d.ts
npm run build:bundle   # 只出 bundle
npm run pack:skin      # 打包 pet skin
```

产物 `embed-sdk/dist/dock-embed.js`。宿主页在 TUI `/pair` 开启回环网关后再打开。协议是 `dock.1`，细节见 [embed-sdk/README.md](../embed-sdk/README.md)。

## 在哪改

| 要做的事 | 落点 |
|---|---|
| 加 / 改模型工具 | `dock-harness/dock-spine/src/` 的工具粒 + 同步 `docs/tools/<name>.md`（及 `TOOLS.md` 索引行）|
| 加 / 改斜杠、快捷键、overlay | 宿主无关的命令：功能插件里 `register_commands`（带 handler）；终端专属：`dock-surfaces/dock-tui/` `CATALOG`；同步 `CLI.md` |
| 加 named service / waterfall 拦截 | `dock-harness/dock-spine/`，`inject` 后在调用点 live-lookup |
| 动挂载顺序 | `install_app`（`dock-spine`）或 `dock-cli` 的 `main` |
| 回环网关 / `dock.1` | `dock-surfaces/dock-gateway/` |
| 宿主页注入 | `embed-sdk/` |
| 插件（`.dock/plugins/<id>/`，`cordis_plugin` 热装） | 内置 skill `dock-harness` 的 `references/plugins.md`（`dock-harness/dock-spine/src/tools/skills/builtin/dock-harness/`） |
| Agent 预设 YAML | 内置在 `dock-harness/dock-spine/presets/`；用户 / 项目覆盖在 `~/.dock/presets/`、`.dock/presets/` |

`.agents/skills/` 与 `skills/` 都会被运行时扫描（前者 Agents scope，后者 Bundled）。同名时项目 `.dock/skills` > `.agents/skills` > `~/.dock/skills` > `skills/` > 共享 `~/.agents/skills` > 内置 `$DOCK_HOME/bundled/skills/`（编译期嵌入，启动物化到缓存）。

## 调试

- `/context` 与顶栏 live-lookup `ContextBook.window()`，按段看提示词 token 占用。
- `/mcps` 里 Space 立即 dispose / 重连，用于验证 MCP fail-open 与隐藏工具注册。
- `/pair` 看回环网关状态与实际端口；`[::1]` 绑失败会打 stderr 并出现在 `/pair` 与 `initialize.connection.companion`，不是静默失败。
- 会话问题先看 `$DOCK_HOME/sessions/<cwd-key>/<id>/`（`meta.json` / `chat_history.jsonl`）。
- 子代理在那个会话目录的 `subagents/<agent-id>/` 下（`subagent.json` 是抬头）。
- 命中率掉下去时开 `DOCK_CACHE_DEBUG=1`（见上面的环境变量表），看 `$DOCK_HOME/scratch/cache-debug.log`：它把每次请求与同一会话上一次逐条比对，第一处不同报下标与字节偏移，并把上游的 read / write / miss 贴在同一条记录下，用来分辨「前缀真被改写了」还是「上游计数问题」。前缀一字节没变（同前 N/N）却是 `read 0`，先看「路由」那行：订阅通道不带会话头、不回传 turn-state，请求会随机落到别的机器（见 `docs/CHATGPT-SIWC.md`「前缀缓存」）。
- 改工具表后用 `cargo test -p dock-spine --test round -- install_app_registers` 核对。
- `dock-gateway` 的测试全程打 loopback HTTP（`127.0.0.1` 与 `[::1]`）。环境里设了 HTTP 代理时，必须把回环地址放进 `no_proxy` / `NO_PROXY`，否则请求会被代理接管，症状是成片 502 与无响应体。

## 仓库流程 skills

- `.agents/skills/git-commit/SKILL.md` — 提交（Conventional Commits、只 stage 任务相关文件）
- `.agents/skills/create-pr/SKILL.md` — 开 PR
- `dock-harness/dock-spine/src/tools/skills/builtin/dock-harness/` — Dock 自述与扩展手册（内置技能，含插件 / 工作流 / 预设的参考、例子和脚本）

贡献流程见 [CONTRIBUTING.md](../CONTRIBUTING.md)；安全上报见 [SECURITY.md](../SECURITY.md)。
