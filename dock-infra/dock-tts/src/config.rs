//! `[tts]`：只认用户级的 `$DOCK_HOME/config.toml`。

use std::path::Path;

use serde::Deserialize;

const DEFAULT_TIMEOUT_SECS: u64 = 90;

#[derive(Clone, PartialEq, Eq)]
pub struct TtsConfig {
    /// 到 `/v1` 为止，末尾没有斜杠。
    pub api_base_url: String,
    pub model: String,
    pub voice: String,
    pub api_key: Option<String>,
    pub timeout_secs: u64,
}

/// 密钥不进日志。
impl std::fmt::Debug for TtsConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsConfig")
            .field("api_base_url", &self.api_base_url)
            .field("model", &self.model)
            .field("voice", &self.voice)
            .field("api_key", &self.api_key.as_ref().map(|_| "***"))
            .field("timeout_secs", &self.timeout_secs)
            .finish()
    }
}

#[derive(Deserialize)]
struct File {
    tts: Option<Section>,
}

#[derive(Deserialize)]
struct Section {
    api_base_url: Option<String>,
    model: Option<String>,
    voice: Option<String>,
    api_key: Option<String>,
    env_key: Option<String>,
    timeout_secs: Option<u64>,
}

fn filled(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

impl TtsConfig {
    /// 地址 + 模型 + 音色的摘要，不含密钥：变了，之前合成的声音就不能接着用。
    pub fn id(&self) -> String {
        crate::cache::key(&[&self.api_base_url, &self.model, &self.voice])[..16].to_string()
    }

    /// 没有配置文件、没有 `[tts]`、没写地址：`None`（没开）。写了但不对：报错。
    pub fn load(dock_home: &Path) -> Result<Option<Self>, String> {
        let text = match std::fs::read_to_string(dock_home.join("config.toml")) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("读 config.toml 失败：{e}")),
        };
        Self::parse(&text, |name| {
            filled(std::env::var(name).ok()).or_else(|| secret(dock_home, name))
        })
    }

    fn parse(text: &str, key: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let file: File = toml::from_str(text)
            .map_err(|e| format!("config.toml 的 [tts] 读不懂：{}", e.message()))?;
        let Some(s) = file.tts else { return Ok(None) };
        let Some(base) = filled(s.api_base_url) else {
            return Ok(None);
        };
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("[tts] api_base_url 要以 http:// 或 https:// 开头".into());
        }
        let api_key = match (filled(s.api_key), filled(s.env_key)) {
            (Some(k), _) => Some(k),
            (None, Some(name)) => {
                Some(key(&name).ok_or_else(|| format!("[tts] env_key 指的 {name} 没有设置"))?)
            }
            (None, None) => None,
        };
        Ok(Some(Self {
            api_base_url: base.trim_end_matches('/').to_string(),
            model: filled(s.model).unwrap_or_else(|| "tts-1".into()),
            voice: filled(s.voice).unwrap_or_else(|| "alloy".into()),
            api_key,
            timeout_secs: s
                .timeout_secs
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_TIMEOUT_SECS),
        }))
    }
}

/// `secrets.json` 里同名的那项（桌面端设置页存密钥的地方）。
fn secret(dock_home: &Path, name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dock_home.join("secrets.json")).ok()?;
    let all: serde_json::Value = serde_json::from_str(&text).ok()?;
    filled(all.get(name)?.as_str().map(str::to_string))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Option<TtsConfig>, String> {
        TtsConfig::parse(text, |n| (n == "KEY").then(|| "sk-1".to_string()))
    }

    #[test]
    fn absent_means_off_and_defaults_fill_in() {
        assert_eq!(parse("[models]\ndefault = \"x\"").unwrap(), None);
        assert_eq!(parse("[tts]\nmodel = \"m\"").unwrap(), None);
        let c = parse("[tts]\napi_base_url = \"http://127.0.0.1:1/v1/\"")
            .unwrap()
            .unwrap();
        assert_eq!(c.api_base_url, "http://127.0.0.1:1/v1");
        assert_eq!((c.model.as_str(), c.voice.as_str()), ("tts-1", "alloy"));
        assert_eq!(c.api_key, None);
        let moved = parse("[tts]\napi_base_url = \"http://127.0.0.1:2/v1\"")
            .unwrap()
            .unwrap();
        assert_ne!(c.id(), moved.id(), "只换地址也算换了");
    }

    #[test]
    fn mistakes_are_reported_and_keys_stay_out_of_debug() {
        assert!(parse("[tts]\napi_base_url = \"127.0.0.1\"").is_err());
        assert!(
            parse("[tts]\napi_base_url = \"http://a/v1\"\nenv_key = \"NOPE\"")
                .unwrap_err()
                .contains("NOPE")
        );
        let c = parse("[tts]\napi_base_url = \"http://a/v1\"\nenv_key = \"KEY\"")
            .unwrap()
            .unwrap();
        assert_eq!(c.api_key.as_deref(), Some("sk-1"));
        assert!(!format!("{c:?}").contains("sk-1"));
    }

    #[test]
    fn key_falls_back_to_secrets_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("secrets.json"),
            r#"{"DOCK_TTS_TEST_ONLY":"s"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[tts]\napi_base_url = \"http://a/v1\"\nenv_key = \"DOCK_TTS_TEST_ONLY\"",
        )
        .unwrap();
        let c = TtsConfig::load(dir.path()).unwrap().unwrap();
        assert_eq!(c.api_key.as_deref(), Some("s"));
    }
}
