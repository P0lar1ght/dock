# dock-llm

Dock 的模型网关。**不含插件**，不依赖内核 `cordis`；spine 的 `llm/http` 把它接成 `"llm"` 的 HTTP 采样器。

- `sample(cfg, host, request, on_delta)`：按 `[model.<id>]` 的协议发一次采样，流式回 `StreamDelta`。
  三条 wire：Responses（默认）、chat/completions、Anthropic Messages。传输失败 / 503 重试、Stop 取消、
  流被切断时丢掉没收完的工具调用。
- 订阅通道（模型写了 `auth = "..."`）：向 `dock-auth` 的 `AuthManager` 要 token，按通道策略改写请求体，
  401 换 token 重发一次、400 去掉上游不收的字段再发，会话头与一轮的粘性路由令牌。
- `SampleConfig`：模型、运行时开关（思考 / 强度 / 协议）、委派覆写、兜底地址与密钥、鉴权服务。
- `SampleHost`：宿主给出这次采样的会话（图片、会话 id、身份）、取消信号、一轮的路由令牌；都有缺省。
- `catalog`（models.dev 目录）、`probe`（试连上游、列模型）、`estimate_text_tokens`。

`test-util` 特性：依赖方的测试里 LLM 客户端不走代理（只连本机假服务）。

```bash
cargo test -p dock-llm
```
