# dock-tts

把一句话交给语音服务，拿回一段 WAV。不含插件，也不依赖 `dock-base`（画布服务是独立进程，别的 MCP 宿主也用）。

- 只认 OpenAI 兼容的 `POST {api_base_url}/audio/speech`，不绑定哪个模型。
- 没配 `[tts]` 就是没有：调用方退回系统语音。
- 同一句话（地址 + 模型 + 音色 + 文字）只合成一次，存在 `$DOCK_HOME/cache/tts/`，超过 200 MB 从最久没用的删起。
- 一次只发一个请求：本机的语音模型通常只有一份，并着发只会互相拖慢。
- 本机地址（`localhost` / 回环 IP）不走系统代理。
- 连着念几句共用一条连接；服务器要从 https 转到 http 就中止，密钥和文字不走明文。

## 配置

只认用户级的 `$DOCK_HOME/config.toml`；项目里的 `.dock/config.toml` 写了不算（不然一个仓库就能把旁白的文字发到别处去）。每次调用现读，改了不用重启。

```toml
[tts]
api_base_url = "http://127.0.0.1:8123/v1"
model = "omnivoice"
voice = "me"
# env_key = "OPENAI_API_KEY"   # 先找环境变量，再找 $DOCK_HOME/secrets.json；本机服务不用写
# timeout_secs = 90
```

## API

```rust
let Some(config) = TtsConfig::load(&dock_home())? else { return };   // 没配
let speech = Tts::new(&dock_home()).speak(&config, "你好").await?;    // speech.wav / speech.seconds
```

服务要回 WAV（请求里带 `response_format: "wav"`）。边生成边发的服务常在头里写不出长度，这里按实际大小补好。
