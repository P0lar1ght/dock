# 审计

开了审计的页，它做过什么都记进一份和聊天记录分开的审计日志：
工具调用、命令、命令和浏览器的出网（HTTPS 解密）。
任务结束可以导出报告，看链路图、时间线、每次请求的头和正文。

审计不减少 agent 能做的事：工具一颗不少，命令照常跑，连不上的不会因为审计而连不上。
它只是看得见、记得住、证明得了。

审计是[沙箱](SANDBOX.md)的观测与审计部分：开着沙箱的页才记。
引擎在 crate `dock-sandbox` 的 `audit` 模块（不含插件），
接进 Dock 的是 spine 的 `audit` 插件（`dock-harness/dock-spine/src/host/audit.rs`）。

## 开关

- 跟着沙箱走：`/sandbox on` 开当前页（别名 `/audit`），`/sandbox off` 关。
- `$DOCK_HOME/config.toml` 写 `[sandbox] enabled = true`，新开的页默认开。
- 开关跟着会话落盘（`meta.json` 的 `sandbox_enabled`）：开着沙箱的会话，Dock 重启后打开还是开着，接着记、接着限制。
  老会话没记这个字段，按配置的默认。
- 只认用户配置：项目 `.dock/config.toml` 里的 `[sandbox]` 不认，仓库作者不能替你关掉审计、改它记什么。
- 子代理（含工作流派的）记进派它那一页的审计。
- **关着时什么都不做**：不起出口代理、不注入环境变量、不写盘，开销为零。

## 记什么

| 记录 | 什么时候 | 内容 |
|---|---|---|
| `audit` | 开 / 关 / 出错 | 页、会话 id、工作目录、是否解密 |
| `tool_call` | `tools/pre-execute` | 工具、调用 id、参数（16KB 内全文，另记长度和哈希）、是否被拦 |
| `tool_result` | `tools/execute` | 调用 id、成败、结果开头 4KB、长度、哈希、图片数 |
| `command` / `command_end` | `jobs` 起进程 / 结束 | job id、调用 id、程序、命令全文、目录 / 退出码、耗时 |
| `net` | 一次出网 | 见下 |
| `ws` | WebSocket 连上后：攒了消息每 2 秒一段、关了（断了）最后一段 | 连接 id、这一段的消息（存成正文块）、到目前的条数、关闭帧，见下 |

每条出网的 `tag` 是发起它的命令的 job id（浏览器的是 `browser:<标签页>`），
所以链路是通的：工具调用 → 命令 → 出网。

## 出网怎么记

| 出口 | 怎么记 | 看得到 |
|---|---|---|
| 命令和它的子进程 | 每条命令一个回环出口代理口，注入代理和证书的环境变量 | 解密时：方法、网址、状态、头、正文开头，WebSocket 的每条消息；不解密时：目的地、字节数 |
| 内置浏览器 | CDP Network 事件（浏览器服务自己写 `browser.jsonl`） | 方法、网址、状态、头、远端 IP；页面文档、XHR、fetch 的正文开头；WebSocket（`webSocket*` 事件）的握手和每条消息 |
| Dock 自己（模型请求、web_fetch、MCP HTTP） | 工具调用记录 | 模型请求本身在聊天记录里，不重复存 |

### 命令的出口代理（`dock_sandbox::audit::proxy`）

- HTTP 代理协议，只听 `127.0.0.1`，每条命令一个口，流量记录带上那条命令的 job id。
- 出网先过沙箱策略（`[[sandbox.rules]]` 的 `host`，见 [SANDBOX](SANDBOX.md)）：`deny` 回 403 并记一条，`ask` 在发起命令的那一页问。
- 环境变量（`dock_sandbox::audit::env`）：
  - 代理：`HTTP(S)_PROXY` / `ALL_PROXY` 大小写两套、`NO_PROXY`、`NODE_USE_ENV_PROXY=1`。
  - 证书：`SSL_CERT_FILE` / `CURL_CA_BUNDLE` / `REQUESTS_CA_BUNDLE` / `GIT_SSL_CAINFO` / `CARGO_HTTP_CAINFO` / `PIP_CERT` / `npm_config_cafile` 指向「系统根证书 + Dock 根证书」，`NODE_EXTRA_CA_CERTS` 指向 Dock 根证书。
  - 写成命令前面的 `export …;`：命令是 `bash -lc` 起的，`~/.bash_profile` 里自己 export 的代理会盖掉进程环境。
- 发往本机（`localhost`、`127.0.0.1`、`::1`）的不走代理：那不是出网，本地开发服务器照常连。
- 用户本来就有代理（Dock 进程环境里，或者登录 shell 的 profile 里 export 的）：出口代理往外连时经它走，本来要靠它才连得上外网的命令照样连得上。只认 `http://` 代理。

### HTTPS 解密

- Dock 自己的根证书在 `$DOCK_HOME/audit/ca/`（私钥 0600），第一次用时生成。
  只经命令的环境变量信任，**不装进系统钥匙串**，不影响 Dock 以外的程序。
- 代理按主机现签叶子证书（ECDSA P-256，30 天，带 AKI：Python 3.13+ 的严格校验要它）。
- **先连上游、先验上游证书**（系统证书库），过了才对客户端做中间人。
- 下面这些原样转发，只记目的地和字节数，不让命令因为审计而失败：
  - 上游证书过不了系统校验（自签的开发服务器、客户端加了 `-k`）：交给客户端自己判断。
  - 上游只会 TLS 1.0 / 1.1 或老套件：代理只讲 TLS 1.2 / 1.3，谈不拢就交给客户端自己连。
  - 客户端只说 h2（gRPC）：解密后只能讲 HTTP/1.1。
  - 客户端拒绝了 Dock 根证书：那一次失败，之后这个主机原样转发。两种都认：
    - 握手里收到证书类的 alert（UnknownCA、BadCertificate 等，macOS 的 curl、rustls 客户端会发）：确定被拒，记进 `$DOCK_HOME/audit/passthrough.json`，30 天内都原样转发。
    - 说不准的：握手里别的失败（断网、进程被杀、macOS 系统 TLS 不发 alert 直接断开），或握手做完 3 秒内一个字节不发就断开（Linux 上 curl 8 + OpenSSL 握手后才验证书）。只在这次运行里原样转发，不落盘，重启后再试着解密。
    - `/sandbox passthrough` 列出名单（标出哪些只在这次运行里），`/sandbox passthrough clear [主机]` 从盘上和正在跑的代理里一起清掉。
  - 已知不读证书环境变量的：macOS 上的 Go、Java（看 CONNECT 的 User-Agent）。
  - 既不是 TLS、也不是 HTTP 的隧道（SSH over CONNECT 之类）。
    隧道里是明文 HTTP 的（`ws://`、`http://` 经 CONNECT 走代理：Python websockets、`curl --proxytunnel`）照明文代理请求那样逐个记；
    只认第一包里一行完整的 `方法 路径 HTTP/1.x`，别的明文协议照样原样转发。
- 凭据类的头（`Authorization`、`Cookie`、`Set-Cookie`、`X-Api-Key`…）默认原样记：HTTP 历史里看得到真实的请求，能照着复现。
  `redact_secrets = true` 遮住，留长度和 sha256 前 12 位：能比对是不是同一个，看不到原文。
  原样记时审计日志里就有这些凭据（含内置浏览器登录站点的 Cookie），导出、分享前留意。
  **正文不遮**：只按 `body_cap_kb` 截断。登录接口回的 token、表单里提交的密码会原样留在 `bodies/` 里，导出报告前留意。
- 本机实测（2026-11，macOS）：curl、git、python urllib、npm、Node 原生 fetch 都能解密；Go 原样转发。

### WebSocket（`dock_sandbox::audit::ws`）

- 握手照常记一条 `net`：`scheme` 是 `ws` / `wss`、状态 101、请求和响应的头，带上 `ws.conn`（连接 id）。
- 之后的消息：
  - 命令走的出口代理在转发的字节里认帧（RFC 6455）：分片拼好，协商了 permessage-deflate 的跟着解压（带上下文）。转发的字节原样不动；认不出了（不是 WebSocket 帧、不认识的扩展）就停下，之后只计字节，并写明原因。
  - 内置浏览器从 CDP 拿现成的帧（已解压），时间用 CDP 自己的时间戳；字节数按内容算（CDP 不给线上的）。
- 按段记（`kind = "ws"`，同一个 `conn`）：攒了消息每 2 秒写一段，开着的连接也看得到；只有计数在变时 30 秒一段；关了、断了、Dock 退出写最后一段（`done`）。
  没有最后一段、记它的那次运行也结束了（Dock 被强杀之类）的，算「结束时还开着」。
- 留多少：一条连接最多 2000 条消息，每个方向的内容合计最多 `body_cap_kb`，一段的消息存成一个正文块；超出的只计条数和字节。内容和正文一样不遮。
- ping / pong / 关闭帧也记，关闭帧记谁先关、关闭码、原因。交换过关闭帧之后的断开不算出错。

## 存哪、怎么证明

- `$DOCK_HOME/audit/<开始时刻>-<会话>/`：`events.jsonl`（Dock 写）、`browser.jsonl`（浏览器服务写）、`bodies/<sha256>`（正文块、WebSocket 一段的消息，同内容只存一份）。
- Dock 每起一次、会话开着沙箱就另开一份目录；一页换了会话，前一个记「结束」、新的另开。
  行为轨迹、HTTP 历史、`/sandbox graph`、`/sandbox status` 把这个会话的每一份按时间接起来看
  （沙箱现在关着也照样看得到之前的）。之前几次的 job id 后面带 `@<第几次>`：job 每次都从 `job-1` 数起，不改会串。
  `/sandbox export` 只导出这一次运行的那份。
- 只追加。每行带上一行的 sha256（`prev`），改过或删过中间一行，之后的链就断了；记录引用的正文块不见了、内容对不上哈希也算。`/sandbox` 状态里和导出的 `verify.txt` 都会说。
- 写盘在单独的线程上：调用方只往有界队列（8192 条）里放，满了丢掉、计数，下一条记录里报 `dropped`。审计不拖慢 agent。关掉沙箱、退出时等这个线程把队列写完。
- 正文最多记 `body_cap_kb`（默认 256KB），之后只计长度。浏览器只取页面文档、XHR、fetch 的正文，大于 4MB 的不取。

## 看和导出

- `/sandbox`：状态（记录在哪、多少条、哈希链完不完好、出口代理、直通名单）。
- `/sandbox graph`：链路图。会话 → 工具 → 命令里的程序 → 目的主机，边上是次数和流量，
  主机多了每个来源只列流量最大的 8 个。终端里是缩进树，后面附 Mermaid（桌面端画成图）。
- `/sandbox export`：`<审计目录>/export-<时刻>/`，里面有：
  - `report.html`：自包含、不带脚本、打开不出网。概况、完整性、链路图（离线渲染成 SVG）、没解密的连接和原因、时间线；每次出网可以展开看头和正文开头，WebSocket 握手底下列出消息（最多 200 条）。
  - 原始 `*.jsonl`、`bodies/`、`verify.txt`。

### 桌面端：行为轨迹

工具面板 › 沙箱 › 行为轨迹（或面板头的「再叠一页」）。只在开了沙箱的页有内容，面板开着时每 2.5 秒取一次。

- **轨迹**：链路图（会话 → 工具 → 程序 → 主机，线越粗次数越多，出错标红；悬停高亮整条链路，点节点只看和它有关的时间线）和时间线。
- **HTTP 历史**：每次出网一行（方法、主机 / 路径、状态、大小、耗时、解没解密），点一行并排看原样的请求包和响应包：请求行 / 状态行、头、正文（JSON 可美化，gzip / deflate / br 已解开，二进制看十六进制）。没解密的连接只有目的地、字节数和原因。
  WebSocket 是握手那一行（`WS`，带发出 / 收到条数，开着的标「开着」）：点开是「消息」页（方向、时间、类型、大小、内容开头，点一条展开全文，可按方向和内容过滤；连接开着时跟着刷新）和「握手」页（原样的请求包 / 响应包）。
- 数据走 dock.1 `sandbox/status` / `sandbox/trace` / `sandbox/http` / `sandbox/flow`（见 dock-surfaces/dock-gateway/README.md）。

## 已知缺口

- 不认代理环境变量、自己直连的程序看不到（老版本 Node 的原生 fetch、写死地址的二进制）。下一步：Linux 用 seccomp 用户通知观察 `connect()`，macOS 扫命令进程树的 socket。
- MCP stdio 服务器、LSP、cua-driver 驱动的桌面应用不经出口代理。
- 改了 `[sandbox]` 的 `decrypt` / `body_cap_kb` / `redact_secrets` 要重启 Dock（出口代理第一次用时按当时的配置起）。
- 不认代理环境变量的程序：开了限制并设 `network = "proxy"` 时（macOS）它们连不上，出网一条不漏；没开时看不到。

## 配置

在 `[sandbox]` 里（见 [SANDBOX](SANDBOX.md)「配置」）：`decrypt`、`body_cap_kb`、`redact_secrets`。

## 手动试

```sh
cargo run -p dock-sandbox --example egress -- curl -s https://example.com -o /dev/null
```

跑完列出出网、打印链路树，并导出一份报告。
