# 网络取回（tool-web）

> 属于 [TOOLS.md](../../TOOLS.md) 的一部分。改这一块只需要读本文件。

## `tool-web`

- **ctx**：`"tools"`
- **模型工具**：`web_fetch` `web_search`，登录了 Grok 订阅再加 `x_search`

一颗插件两个 register（`dock-spine` 的 `tools/web.rs`，只有接线）。引擎在库 `dock-harness/dock-web`：`fetch` 取网页、`search` 搜网页、`ssrf` 出网策略；插件脚本的 `http_request`（`dynamic_runner/rhai_http.rs`）用同一份 `ssrf`。两颗不写进任何内置预设的 `on_demand_tools`（只读子代理没有 `use_tool`），所以默认进 sampler 与 `specs_for_model`；`own_registered`把 dispose 交给 fiber，插件卸载时两个 register 一起撤。

`ssrf` / `http` / `domain` / `error` 复制自 Grok `xai-grok-tools` 的 `web_fetch`，剥掉了 `register_resource!`、schemars 与 xAI 账号 client。

设置**每次调用现读**：在设置页改了代理、白名单，填了搜索密钥，下一次调用就生效，不用重启。

## 管道

`fetch_url(raw, params)`（`dock-web/src/fetch.rs`）：

1. **`validate_url`**——scheme 只收 `http`/`https`；长度 ≤ 2000（`MAX_URL_LENGTH`）；**URL 里带账密直接拒**（`CredentialsInUrl`）；主机名点分段少于 2 且不是显式本地主机时拒（`SingleLabelHost`，`https://intranet/` 进不来）。
2. **`upgrade_to_https`**——`http` 无条件抬到 `https`，**显式 loopback 主机除外**（否则 `http://127.0.0.1:8080` 会被抬成 https 而连不上）。
3. **域名 allowlist**——`params.allowed_domains()` 为 `None` 时整段跳过，SSRF 仍生效。
4. **`HttpClient`**——reqwest，`redirect::Policy::none`（跳转靠手搓），10s connect / 默认 60s total，gzip+brotli+deflate，`pool_max_idle_per_host(2)`。客户端存在 `ArcSwapOption` 里，遇到 `HttpRequest` 错误就 `invalidate()`，下次调用重建。
5. **`fetch_hops`**——手搓跳转循环，**每一跳都重跑 `check_ssrf`**。同 host 才跟（`is_same_host` 只比 `host_str`，不比端口/scheme），最多 10 跳。跨 host 不当错误抛，而是返回一条 `FetchResult::CrossHostRedirect`，变成 `Fetched::Note`「Make a new web_fetch call with the redirect URL if needed.」——模型自己决定跟不跟。
6. **认出是什么**（`body.rs`）——先看内容开头的标记，再看 `Content-Type`（服务器常标错）：
   - **文字**：HTML 交给 `htmd` 转 markdown，跳过 `script` / `style` / `noscript` / `svg` / `iframe` / `object` / `embed`；别的原样。
     编码：本来就是合法 UTF-8 的直接用，不是的看响应头、`<meta>`、XML 声明（GBK、UTF-16 都认）。
   - **文件**：PDF、图片、Office、压缩包、别的二进制。
7. **写成结果**（`Fetched::render`）：
   - 正文不超过 `max_markdown_length`（默认 30 000 **字节**）：整份给。
   - 更长：给开头（停在行尾；第一行就放不下时停在行中间，提示里会说从那一行重读），全文存到 `$DOCK_HOME/tool-output/<本进程>-<调用 id>.md`，写明从第几行接着读；
     有特别长的行（压成一行的 JSON）就改让它用 bash 查。和 `bash`、`grep` 的大输出同一个目录、同样留 7 天。
   - 文件：存到同一个目录，内容不进对话，只说是什么、多大、存在哪；`read_file` 打得开的（图片、PDF、pptx）叫它去开。
   - **插件脚本**（`host.call_tool`）要的是能解析的整份正文：长文字不存文件，上限 100 000，超了截断标 `[truncated]`；
     抓到 PDF、图片这类文件时和模型一样，存盘并回路径。
8. **对方忙**：429 / 503 带 `Retry-After` 且不超过 10 秒，等一次再取；更久、或等过还不行，就把状态码和要等多久交给模型。
9. **成品形状**：`HTTP {status} {final_url}\n\n{text}`。

请求头固定 `Accept: text/markdown,text/html,…`、`Accept-Language: en-US;q=0.9`，UA 是 `Mozilla/5.0 (compatible; grok-agent/1.0; +https://x.ai)`。

### 参数与边界

| 项 | 默认 | 备注 |
|---|---|---|
| `timeout_secs` | 60 | connect 恒 10s，不可配 |
| `max_content_length` | 10 MB | 超了报 `ResponseTooLarge`，边下边数、超了就断开 |
| `max_markdown_length` | 30 000 | 一次放进对话多少；2026-12 量过 340 次抓取：一半不到 9 KB，八成不到 30 KB |
| `MAX_URL_LENGTH` | 2000 | 安全边界，不可配 |
| `MAX_REDIRECTS` | 10 | 安全边界，不可配 |

**「报错」有两种壳。** 真错误经 `WebFetchError` 变成标了 `is_error` 的结果，文案如 `SSRF blocked: …`、`HTTP request failed: …`。但**域名被 allowlist 拒**和**跨 host 重定向**返回的是 `Ok(String)`，内容却以 `Error:` 开头——调用方看到的是「成功返回了一段以 Error 开头的文本」。这是 Grok 带过来的形状，不是本仓引入的，改它要连模型侧话术一起调。

## SSRF

`ssrf.rs` 的策略，`check_ssrf`在**每跳**执行：

- **DNS 先解**（`tokio::net::lookup_host`），解析出的地址**只要有一个非公网就整条拒**（`addrs.iter().find(...)`）——不是「挑一个公网的用」。空结果报 `DnsEmpty`。DNS rebinding 由此关闭：`evil.example.com` 指向 `127.0.0.1` 一样拦。
- 非公网清单（`is_non_public_ipv4`）：loopback、RFC 1918、link-local、`0.0.0.0/8`、`100.64.0.0/10`（CGNAT，云元数据那类）、`192.0.0.0/24`、三个 TEST-NET、`198.18.0.0/15`（RFC 2544 benchmarking）、`240.0.0.0/4`。IPv6 侧：loopback / unspecified / multicast / ULA / link-local，IPv4-mapped 递归按 v4 判。
- `allow_local`（`[toolset.web_fetch]`）只在**主机名本身是显式本地**（`localhost`、`127.0.0.0/8` 字面量、`::1`，含 IPv4-mapped 形式）时开 loopback，且**私有/link-local 永不开**。所以它救不了内网，也不给 rebinding 留口（`rebinding_hostname_to_loopback_stays_blocked`）。
- 被拦的文案：`SSRF blocked: {host} resolves to private/internal IP {ip}`。若主机名含 `github` **且 PATH 上真有 `gh`**，追加一句 ``. Use the `gh` CLI instead (e.g. `gh pr view` or `gh api`).``——为的是别让模型把「私网不可达」误判成「没有这个资源」。

### 配了代理时跳过本地 DNS 预检

`check_ssrf` 的第三个参数 `via_proxy` 来自 `WebFetchParams::via_proxy()`（即 `proxy_endpoint` 非空，**空白串不算**）。`skips_local_dns(host, via_proxy)` 为真时整个 DNS 预检直接跳过，连 `lookup_host` 都不发。

理由：出口是代理，连接目的地址由**代理侧**解析，本地这次查询的结果跟请求会连到哪里没有关系。fake-ip / 分流 DNS 下它返回的是保留段假址（本机实测 `example.com` → `198.18.0.164`，正好落在上面那条 RFC 2544 段里），拿它当证据就会把每一次取页面都判成 SSRF。

两处**仍然不跳过**，它们不依赖本地解析：

| host 形态 | 配了代理 | 没配代理 |
|---|---|---|
| 普通域名 `example.com` | 跳过预检，交给代理 | 照旧查 DNS 并逐地址判 |
| IP 字面量 `10.0.0.1` / `169.254.169.254` / `1.1.1.1` | 照旧按 `is_blocked_for_host` 判 | 同左 |
| 显式本地主机名 `localhost` / `127.0.0.1` / `::1` | 照旧，仍由 `allow_local` 决定 | 同左 |

**这是配置代理隐含的信任转移，说明白写在这里**：代理若是本机进程（Clash 那种），它自己会去解析并连内网，也就是说代理成了信任边界。`skips_local_dns` 放开的只是「本地解析结果」这个**证据**，不是权限本身。

### 在 fake-ip 机器上的可用配置

```
[toolset.web_fetch]
proxy_endpoint = "http://127.0.0.1:7897"   # Clash Verge 的 mixed 端口，默认 7897
```

**`proxy_endpoint` 必须指向一个真有监听者的 HTTP/SOCKS 口**——它是真的会去连的，不是只当开关用。纯 TUN（系统代理关、核心只起 utun 不起 mixed 端口）的机器上填一个没人听的口，会把每个请求从「被 SSRF 拦」变成「连代理失败」，等于没修。先 `nc -z 127.0.0.1 7897` 确认。

注意 Clash Verge 的 mihomo 核心以 **root** 跑（TUN 需要），`lsof` 用普通用户看不到它的 socket——`lsof -iTCP -sTCP:LISTEN | grep mihomo` 会是空的，那不是「没在听」，用 `nc -z` 探。

> **踩过的坑（触发这次接线的原因）**：接线之前，Clash / Surge 的 TUN fake-ip 模式下 `web_fetch` / `web_search` **100% 被 SSRF 闸拦死**（`example.com` → `198.18.0.164`），而同一个 shell 里 `curl` 完全正常。`ssrf.rs` 的 `blocks_testnet_reserved_and_this_network` 至今仍断言拦 `198.18.0.1`——那条是给**直连**路径的，代理路径现在走 `skips_local_dns` 绕过。

## `web_search`

`Searcher::search`（`dock-web/src/search/mod.rs`）：几个来源按顺序试，一个不行就在**同一次调用**里换下一个。

以前打的是 DuckDuckGo 的 HTML 页。2026-12 它对这类请求一律回人机验证页（HTTP 202），第一次就这样，不是用多了被限，
重试没有用；而且验证页被说成 `No results`，模型会当成真的没有。所以整个换掉了。

| 来源 | 什么时候能用 | 接口 | 实测（2026-12-25） |
|---|---|---|---|
| `kimi` | 模型目录里有 `api.kimi.com` / `api.kimi.ai` 的 `/coding` 地址且有密钥 | `POST https://<同一个域名>/coding/v1/search` | 能用，两次 3.8 秒、6.8 秒；`limit` 不一定照办（要 5 条回 20 条） |
| `minimax` | 目录里有 `api.minimax.io` / `api.minimaxi.com` / `api.minimax.cn` 且有密钥（多把时先用 `sk-cp-` 的） | `POST https://<同一个域名>/v1/coding_plan/search` | **没见过成功的回应**：手上的密钥被拒（`2049 invalid api key`），按官方 MCP 服务的代码写的 |
| `exa` | 总能用；`EXA_API_KEY` 可选 | `https://mcp.exa.ai/mcp` 的 `web_search_exa`（直接 `tools/call`，不用握手） | 免 key 约 1 秒；8 个一起发有 5 个 429（`Retry-After: 1`） |
| `grok` | 登录了 Grok 订阅（`/auth login grok`） | `POST https://api.x.ai/v1/responses`，带服务端工具 `web_search` | 能用，7–13 秒；花订阅额度，所以默认垫底 |

顺序和开关是 `[toolset.web_search] sources`。密钥只发给它原本配的那家自己的 https 域名（`sources.rs` 的 `endpoint_for`）：
项目配置写个别的地址骗不走密钥。来源、密钥每次搜索现算。

**限流和出错怎么处理：**

- 上游说等不超过 2 秒（或没说）就原地等了再试，一个来源最多 3 次请求。
- Exa 免 key 同时最多 2 个请求在外面，多的排队。实测 8 个并发搜索全部成功，最慢 3.9 秒。
- 出过错的来源排到后面一阵（限流 30 秒、别的错 60 秒、密钥不行 10 分钟），**不是停用**：别的都不行时照样试它，
  只剩一个来源时不会锁死。换了密钥立刻重新算。
- 只有上游明说要等很久（`Retry-After`）的，没到时间不去请求它。
- 一家说没有，再问下一家；都说没有才回 `No results`。
- 一家都没答上来是**报错**（`is_error`），列出每个来源的原因，写明「不代表没有结果」。
- 同样的搜索 15 分钟内直接用上次的结果。

**结果的样子**（最多 8 条，摘要每条 600 字）。`N. <地址>` 这一行的格式不要动，终端、桌面端、旧客户端都按它认：

```
Search results for "rust 1.88" (source: Exa):
1. https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/
   Announcing Rust 1.88.0 | Rust Blog · 2025-06-26
   The Rust team is happy to announce …
```

**`allowed_domains`**：搜索词里带上 `site:`，结果回来再筛一遍（子域名算在内，能写到路径 `vercel.com/docs`）。
它和 `[toolset.web_fetch] allowed_domains` 是两回事，后者不管搜索。

### Grok 这个来源（`search/grok.rs`）

别的来源是搜索接口，它是让 xAI 的一个模型去搜，做法和 Grok Build 的 `web_search` 一样。不同的是：

- 不要它写的总结，要它按固定结构逐条回（地址、标题、摘要、日期），和别的来源一个样子。
- **地址要核对**：拿上游自己列的来源（引用 + 每次搜索的 `sources`）对。编的扔掉；弄丢 `?id=…` 的换回原样；
  同一页有好几个、分不清的也扔掉。一条都对不上就算这次失败。实测它真的会改地址。
- 模型从这个账号的模型列表里挑：能关掉推理的优先（现在是 `grok-4.3`，搜索次数最少），没有就用最低一档；多代理的不用。
- token 每次现取，失效了由 provider 换一份再发一次。`DOCK_GROK_SUBSCRIPTION=off` 时没有这个来源。
- 限定站点：不超过 5 个域名时交给上游的 `filters`，多了或带路径的写进搜索词，回来都再筛。

## `x_search`

搜 X 上的帖子，只有 Grok 能做。**登录了 Grok 才登记进工具表，登出就收回**（听 `auth/changed`）；别的 Dock 进程里登录的，
这边要重启才看得到。常驻，不进 `on_demand_tools`（只读子代理也要用）。内置预设的 `tools` 都写了它；自己写的预设要用得加上。

| 参数 | 说明 |
|---|---|
| `query` | 搜什么 |
| `allowed_x_handles` / `excluded_x_handles` | 只看 / 不看这些账号，各最多 20 个，不能同时写 |
| `from_date` / `to_date` | `YYYY-MM-DD`（UTC），`to_date` 那天不含。别的写法直接报错：xAI 遇到不认识的日期会悄悄当没写 |

- 结果和 `web_search` 同一个样子，标题是作者。帖子按编号核对（上游给 `x.com/i/status/<编号>`）。
- 搜不到时写明限定了什么：账号改了名、那段时间没发过，都会是零条。实测 `@SpaceX` 有、`@xai` 一条都没有。
- 冷却、等待、缓存和 `web_search` 共用一套；没有别的来源可换。

请求走 `[toolset.web_fetch] proxy_endpoint`（配了的话）。不过 SSRF 检查：地址是写死的，不是模型给的，也不跟重定向。

## 配置

`[toolset.web_fetch]`，读 `~/.dock/config.toml` < 项目 `.dock/config.toml`，**逐字段**覆盖（项目只写 `timeout_secs` 不会把用户那份的 `proxy_endpoint` 清掉）。解析在 `dock-bus/dock-base/src/config.rs`（`load_web_fetch_config`），工具每次调用现读（`tools/web.rs` 的 `web_fetch_params`）。

| 键 | 默认 | 作用 |
|---|---|---|
| `timeout_secs` | 60 | 请求总超时 |
| `max_content_length` | 10 MB | 响应体上限 |
| `max_markdown_length` | 30 000 | 一次放进对话的正文上限，多的存成文件；插件脚本没配时是 100 000 |
| `allowed_domains` | 不设 = 不限 | 域名白名单，见下 |
| `proxy_endpoint` | 不设 | 转发代理，搜索也走它；**设上即跳过 SSRF 本地 DNS 预检** |
| `allow_local` | false | 只放行显式本地主机名 |

**只有会生效的键进配置面。** Grok 的 `WebFetchParams` 还带 `cache_ttl_secs` / `max_cache_entries` / `context_window_tokens`，但 dock 不缓存网页、也没实现那个 3% 上下文帽——把死键摆出来只会让人以为自己配上了。写进配置的未知键会被 `warn_unknown_toolset_keys` 记一条 `tracing::warn!`（结构体**故意不加** `deny_unknown_fields`：`read_file` 是一把 `toml::from_str` 整份文件的，一个 typo 不该让 models 一起消失）。

**`allowed_domains` 的三种状态不是一个意思**：不写 = 不设闸（SSRF 仍在）；写了 = 只许这些域；写 `[]`（显式空表）= **全部拒绝**——`DomainMatcher` 对空表是「没有一条允许」（`blocks_all_when_empty`）。

`[toolset.web_search]` 只有一个键 `sources`（同样项目盖用户，整个换掉不追加）：不写 = `["kimi", "minimax", "exa", "grok"]`；
没列的就是关掉；`[]` = 一个都不用，`web_search` 会报错说明；认不出的名字忽略并记一条 warn。

注意 `WebFetchParams` 上还有 `#[serde(deny_unknown_fields)]` 和一个 `register_resource!` 时代留下的形状；从 `[toolset.web_fetch]` 进来的是 `WebFetchToolConfig`（`dock-base`），两者靠 `WebFetchParams::from_tool_config` 对接。

## 覆盖

| 面 | 用例 |
|---|---|
| 走通管道 / URL 校验 / htmd / 客户端重建 | `dock-web` 的 `fetch` `http` 单测（离线） |
| SSRF 地址判定与 `allow_local` 双闸 | `dock-web` 的 `ssrf` 单测（离线，只用 IP 字面量） |
| 代理跳过判定的**决策** | `skips_local_dns_only_for_plain_names_under_proxy`（纯函数，环境无关） |
| 代理跳过判定的**行为** | `via_proxy_skips_dns_for_plain_hostname`：同一 `.invalid` 名字，`via_proxy=true` 必须 Ok、`false` 必须 Err |
| 配了代理仍拦 IP 字面量 | `via_proxy_still_blocks_ip_literals` |
| 配置解析 / 逐字段 overlay / 空表 / typo 不毁文件 | `dock-base` 的 `web_fetch_toolset_*`、`unknown_web_fetch_key_does_not_drop_the_rest_of_the_file` |
| 截断不切坏汉字、`Retry-After` 等一次 | `dock-web` 的 `fetch` 单测（连本机假服务） |
| 换来源、限流、冷却、排队、缓存、限定站点 | `dock-web/src/search/tests.rs`（连本机假服务） |
| Grok：地址核对、token 换新、X 的参数 | `dock-web/src/search/grok/tests.rs`（假 provider + 本机假服务） |
| `x_search` 跟着登录出现、收回 | `dock-spine` 的 `tools/web.rs` 单测 |
| 哪些来源能用、密钥不外发 | `dock-web/src/search/sources.rs` 单测 |
| 配置真的到了工具上 | `tests/web_toolset.rs`：白名单在 I/O 前生效、`allow_local` 开关两边、改了配置下一次调用就生效、来源全关时报错 |

`tests/web_toolset.rs` 都刻意不碰外网：白名单在发请求前就拒，`127.0.0.1:1` 是必然连不上的显式本地地址。所以离线 CI 结果确定。

**fake-ip 那条原始故障本身没法进 CI**（跑测试的机器不一定有 fake-ip 解析器），所以拆成两半覆盖：决策用纯函数、I/O 行为用 `.invalid` 名字的 `Err`/`Ok` 对照。真机的端到端验证是手动做的——临时把 `proxy_endpoint` 指到本机 Clash 的 mixed 端口，`web_fetch` 打 `https://example.com/` 与 `https://docs.rs/htmd/latest/htmd/` 都拿到真实正文。那次没有留下测试文件，因为结果依赖本机代理端口。
