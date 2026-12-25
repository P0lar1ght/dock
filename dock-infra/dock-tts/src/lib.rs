//! 语音合成：一句话 → 一段 WAV。只认 OpenAI 兼容的 `/audio/speech`，不绑定模型。
//!
//! 不含插件，也不依赖 `dock-base`：画布服务是独立进程，别的 MCP 宿主也直接跑它。
//! 用法与配置见 README。

mod cache;
mod config;
pub mod wav;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::Mutex;

pub use config::TtsConfig;

/// 一句话最多多少个字符。旁白是一句一句来的，更长的多半是把整篇塞进来了。
pub const MAX_CHARS: usize = 600;
/// 一段音频最多多大。
const MAX_BYTES: usize = 32 << 20;

/// `$DOCK_HOME` > `~/.dock`。
pub fn dock_home() -> PathBuf {
    if let Some(dir) = std::env::var_os("DOCK_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".dock")
}

/// 合成好的一句。
#[derive(Debug, Clone)]
pub struct Speech {
    /// 完整的 WAV 文件。
    pub wav: Vec<u8>,
    pub seconds: f64,
    /// 从缓存里拿的，没有请求服务。
    pub cached: bool,
}

pub struct Tts {
    cache: cache::Cache,
    /// 一次只合成一句。
    turn: Mutex<()>,
    /// 上一句用的客户端，连着念时复用连接和证书校验器。配置每次现读，换了就重建。
    client: std::sync::Mutex<Option<(ClientKind, reqwest::Client)>>,
}

/// 客户端跟着地址变的部分。
#[derive(Clone, Copy, PartialEq)]
struct ClientKind {
    loopback: bool,
    https: bool,
}

impl Tts {
    pub fn new(dock_home: &Path) -> Self {
        Self {
            cache: cache::Cache::new(dock_home.join("cache").join("tts")),
            turn: Mutex::new(()),
            client: Default::default(),
        }
    }

    /// 合成一句。错误是给用户看的中文。
    pub async fn speak(&self, config: &TtsConfig, text: &str) -> Result<Speech, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("要念的文字不能为空".into());
        }
        if text.chars().count() > MAX_CHARS {
            return Err(format!("一次最多念 {MAX_CHARS} 个字，按句分开再来"));
        }
        let key = cache::key(&[&config.api_base_url, &config.model, &config.voice, text]);
        if let Some(hit) = self.hit(&key) {
            return Ok(hit);
        }
        let _turn = self.turn.lock().await;
        // 排队时别人可能刚好合成了同一句。
        if let Some(hit) = self.hit(&key) {
            return Ok(hit);
        }
        let wav = wav::repair(self.request(config, text).await?)?;
        let seconds = wav::seconds(&wav)?;
        // 缓存写不进去（只读、盘满）不影响这一次。
        self.cache.put(&key, &wav);
        Ok(Speech {
            wav,
            seconds,
            cached: false,
        })
    }

    async fn request(&self, config: &TtsConfig, text: &str) -> Result<Vec<u8>, String> {
        let url = format!("{}/audio/speech", config.api_base_url);
        let url = reqwest::Url::parse(&url).map_err(|e| format!("[tts] api_base_url 不对：{e}"))?;
        let client = self.client(ClientKind {
            loopback: is_loopback(&url),
            https: url.scheme() == "https",
        })?;
        post(&client, url, config, text).await
    }

    fn client(&self, kind: ClientKind) -> Result<reqwest::Client, String> {
        let mut slot = self.client.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, client)) = slot.as_ref().filter(|(k, _)| *k == kind) {
            return Ok(client.clone());
        }
        // 明文的本机服务用不着证书：没装 ca-certificates 的 Linux 上也要能配音。
        let tls = kind.https.then(tls_config).transpose();
        let tls = tls.map_err(|e| format!("读系统根证书失败：{e}"))?;
        let client = build_client(kind.loopback, tls)?;
        *slot = Some((kind, client.clone()));
        Ok(client)
    }

    fn hit(&self, key: &str) -> Option<Speech> {
        let wav = self.cache.get(key)?;
        // 坏掉的缓存当没有，重新合成会盖掉它。
        let seconds = wav::seconds(&wav).ok()?;
        Some(Speech {
            wav,
            seconds,
            cached: true,
        })
    }
}

/// 本机地址：系统代理（Clash 之类）连不到它，得直连。
fn is_loopback(url: &reqwest::Url) -> bool {
    match url.host_str() {
        Some("localhost") => true,
        Some(h) => h
            .trim_matches(|c| c == '[' || c == ']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()),
        None => false,
    }
}

/// 和 `dock_base::tls` 同一套（rustls + 系统的证书判断）；本 crate 不依赖 `dock-base`，自带一份。
fn tls_config() -> Result<rustls::ClientConfig, rustls::Error> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone())?;
    Ok(rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

fn build_client(
    loopback: bool,
    tls: Option<rustls::ClientConfig>,
) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .redirect(redirects());
    if loopback {
        builder = builder.no_proxy();
    }
    if let Some(tls) = tls {
        builder = builder.use_preconfigured_tls(tls);
    }
    builder
        .build()
        .map_err(|e| format!("建语音客户端失败：{e}"))
}

/// 同 `dock_base::http::redirects`：不跟从 https 降到 http 的。同一主机同一端口换成 http 时
/// reqwest 不去掉 `Authorization`，密钥和要念的文字就明文发出去了。
fn redirects() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let from_https = attempt
            .previous()
            .last()
            .is_some_and(|u| u.scheme() == "https");
        if from_https && attempt.url().scheme() != "https" {
            return attempt.error("它要从 https 跳到 http，内容会明文传输");
        }
        reqwest::redirect::Policy::limited(10).redirect(attempt)
    })
}

async fn post(
    client: &reqwest::Client,
    url: reqwest::Url,
    config: &TtsConfig,
    text: &str,
) -> Result<Vec<u8>, String> {
    let timeout = Duration::from_secs(config.timeout_secs);
    let mut req = client.post(url).timeout(timeout).json(&json!({
        "model": config.model,
        "voice": config.voice,
        "input": text,
        "response_format": "wav",
    }));
    if let Some(key) = &config.api_key {
        req = req.bearer_auth(key);
    }
    let mut resp = req.send().await.map_err(|e| explain(config, &e))?;
    let status = resp.status();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| explain(config, &e))? {
        if body.len() + chunk.len() > MAX_BYTES {
            return Err("语音服务回的音频太大".into());
        }
        body.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let detail: String = String::from_utf8_lossy(&body).chars().take(200).collect();
        return Err(format!(
            "语音服务回了 {}：{}",
            status.as_u16(),
            detail.trim()
        ));
    }
    Ok(body)
}

fn explain(config: &TtsConfig, e: &reqwest::Error) -> String {
    if e.is_connect() {
        format!("连不上语音服务 {}，它开着吗？", config.api_base_url)
    } else if e.is_timeout() {
        format!("语音服务 {} 秒没合成完", config.timeout_secs)
    } else if let Some(why) = std::error::Error::source(e).filter(|_| e.is_redirect()) {
        format!("没跟语音服务的重定向：{why}")
    } else {
        format!("语音服务出错：{}", e.to_string().replace('\n', " "))
    }
}

#[cfg(test)]
mod tests;
