//! 搜索来源从哪来。
//!
//! - **Kimi / MiniMax**：模型目录里配过它们的套餐（地址是它们自己的域名、有密钥）就能用，
//!   不用另外配。密钥只发给它原本配的那个域名。
//! - **Grok**：登录了 Grok 订阅就能用（调用方把账号交进来，见 [`super::grok`]）。
//! - **Exa**：密钥取 `EXA_API_KEY`（环境变量，再到 `secrets.json`）；没有就用免 key 的额度。
//!
//! 顺序和开关是 `[toolset.web_search] sources`。

use std::fmt;

use dock_base::config::{ModelChoice, WebSearchToolConfig};
use url::Url;

use super::grok::Account;

const EXA_ENDPOINT: &str = "https://mcp.exa.ai/mcp";
/// Exa 密钥的名字：同名环境变量，或 `secrets.json` 里同名的一项。
pub const EXA_KEY_NAME: &str = "EXA_API_KEY";

const KIMI_HOSTS: &[&str] = &["api.kimi.com", "api.kimi.ai"];
const MINIMAX_HOSTS: &[&str] = &["api.minimax.io", "api.minimaxi.com", "api.minimax.cn"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Kimi,
    MiniMax,
    Exa,
    Grok,
}

impl Kind {
    /// 默认顺序。Grok 是让模型去搜，一次十来秒、花订阅额度，所以垫底。
    pub const ALL: [Self; 4] = [Self::Kimi, Self::MiniMax, Self::Exa, Self::Grok];

    /// 配置里的写法。
    pub fn id(self) -> &'static str {
        match self {
            Self::Kimi => "kimi",
            Self::MiniMax => "minimax",
            Self::Exa => "exa",
            Self::Grok => "grok",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        let id = id.trim();
        Self::ALL
            .into_iter()
            .find(|kind| kind.id().eq_ignore_ascii_case(id))
    }
}

/// 凭什么用这个来源。
#[derive(Clone)]
pub enum Access {
    /// 不要凭据。
    Open,
    Key(String),
    /// 订阅账号：短期 token 每次请求现取。
    Account(Account),
}

impl Access {
    /// 换了密钥 / 账号就是另一个身份：之前的错不算在它头上。
    pub(super) fn identity(&self) -> Option<&str> {
        match self {
            Self::Open => None,
            Self::Key(key) => Some(key),
            Self::Account(account) => Some(account.id()),
        }
    }
}

/// 一个能用的来源。
#[derive(Clone)]
pub struct Source {
    pub kind: Kind,
    pub endpoint: String,
    pub access: Access,
}

/// 手写 `Debug`：密钥不进日志。
impl fmt::Debug for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Source")
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field(
                "access",
                &match self.access {
                    Access::Open => "open",
                    Access::Key(_) => "<redacted>",
                    Access::Account(_) => "account",
                },
            )
            .finish()
    }
}

impl Source {
    /// 给人看的名字。
    pub fn label(&self) -> String {
        match (self.kind, &self.access) {
            (Kind::Kimi, _) => "Kimi".into(),
            (Kind::MiniMax, _) => "MiniMax".into(),
            (Kind::Exa, Access::Open) => "Exa（免 key）".into(),
            (Kind::Exa, _) => "Exa".into(),
            (Kind::Grok, _) => "Grok".into(),
        }
    }

    /// 登录着的 Grok 账号这个来源。X 搜索只有它能做。
    pub fn grok(account: Account) -> Self {
        Self {
            kind: Kind::Grok,
            endpoint: account.endpoint(),
            access: Access::Account(account),
        }
    }

    /// 请求头里带的密钥；免 key 和走账号的没有。
    pub(super) fn key(&self) -> Option<&str> {
        match &self.access {
            Access::Key(key) => Some(key),
            _ => None,
        }
    }
}

/// 现在能用的来源，按要试的顺序。每次搜索现算：在设置里填了密钥、改了顺序，下一次就生效。
/// `grok` 是登录着的 Grok 账号。
pub fn load(grok: Option<Account>) -> Vec<Source> {
    resolve(
        &dock_base::config::load_web_search_config(),
        &dock_base::config::load_catalog(),
        std::env::var(EXA_KEY_NAME)
            .ok()
            .or_else(|| dock_base::config::stored_secret(EXA_KEY_NAME)),
        grok,
        ModelChoice::resolved_api_key,
    )
}

fn resolve(
    config: &WebSearchToolConfig,
    catalog: &[ModelChoice],
    exa_key: Option<String>,
    grok: Option<Account>,
    model_key: impl Fn(&ModelChoice) -> Option<String>,
) -> Vec<Source> {
    let mut kinds = Vec::new();
    match &config.sources {
        None => kinds.extend(Kind::ALL),
        Some(ids) => {
            for id in ids {
                match Kind::from_id(id) {
                    Some(kind) if !kinds.contains(&kind) => kinds.push(kind),
                    Some(_) => {}
                    None => tracing::warn!(
                        source = id.as_str(),
                        "unknown [toolset.web_search] source; ignored"
                    ),
                }
            }
        }
    }
    kinds
        .into_iter()
        .filter_map(|kind| match kind {
            Kind::Kimi | Kind::MiniMax => plan(kind, catalog, &model_key),
            Kind::Exa => Some(Source {
                kind,
                endpoint: EXA_ENDPOINT.into(),
                access: exa_key
                    .as_deref()
                    .map(str::trim)
                    .filter(|key| !key.is_empty())
                    .map_or(Access::Open, |key| Access::Key(key.to_string())),
            }),
            Kind::Grok => grok.clone().map(Source::grok),
        })
        .collect()
}

/// 目录里第一条配着这家套餐、又有密钥的模型。
fn plan(
    kind: Kind,
    catalog: &[ModelChoice],
    model_key: impl Fn(&ModelChoice) -> Option<String>,
) -> Option<Source> {
    let mut found = catalog.iter().filter_map(|model| {
        let endpoint = base_urls(model).find_map(|base| endpoint_for(kind, base))?;
        let key = model_key(model)?;
        Some(Source {
            kind,
            endpoint,
            access: Access::Key(key),
        })
    });
    match kind {
        // 按量计费的 key 搜不了；配了好几把时先挑套餐的（`sk-cp-`）。
        Kind::MiniMax => {
            found.min_by_key(|source| !source.key().is_some_and(|key| key.starts_with("sk-cp-")))
        }
        _ => found.next(),
    }
}

fn base_urls(model: &ModelChoice) -> impl Iterator<Item = &str> {
    model.api_base_url.as_deref().into_iter().chain(
        model
            .api_backends
            .iter()
            .filter_map(|b| model.base_url_for(*b)),
    )
}

/// 这个模型地址属于哪家套餐 → 它的搜索接口。只认 https 和它们自己的域名：密钥不会因为
/// 配置里写了别的地址而发到别处去。
fn endpoint_for(kind: Kind, base: &str) -> Option<String> {
    let url = Url::parse(base.trim()).ok()?;
    let host = url.host_str()?;
    if url.scheme() != "https" || url.port().is_some() {
        return None;
    }
    match kind {
        // `api.kimi.com` 只有 `/coding` 下面是套餐。
        Kind::Kimi if KIMI_HOSTS.contains(&host) && url.path().starts_with("/coding") => {
            Some(format!("https://{host}/coding/v1/search"))
        }
        Kind::MiniMax if MINIMAX_HOSTS.contains(&host) => {
            Some(format!("https://{host}/v1/coding_plan/search"))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(接口地址, 行内密钥)` → 真的从 `config.toml` 读出来的目录。
    fn catalog(rows: &[(&str, &str)]) -> Vec<ModelChoice> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let text: String = rows
            .iter()
            .enumerate()
            .map(|(i, (base, key))| {
                format!("[model.m{i}]\napi_base_url = \"{base}\"\napi_key = \"{key}\"\n")
            })
            .collect();
        std::fs::write(&path, text).unwrap();
        let models = dock_base::config::load_catalog_from(&[path]);
        assert_eq!(models.len(), rows.len());
        models
    }

    fn picked(sources: Option<&[&str]>, rows: &[(&str, &str)], exa: Option<&str>) -> Vec<Source> {
        resolve(
            &WebSearchToolConfig {
                sources: sources.map(|ids| ids.iter().map(|id| id.to_string()).collect()),
            },
            &catalog(rows),
            exa.map(str::to_string),
            None,
            |m| m.resolved_api_key_in(std::path::Path::new("/nonexistent")),
        )
    }

    fn kinds(sources: &[Source]) -> Vec<Kind> {
        sources.iter().map(|s| s.kind).collect()
    }

    /// 什么都没配也能搜；配过套餐的自动排在前面。
    #[test]
    fn plans_in_the_catalog_come_first_and_exa_is_always_there() {
        let none = picked(None, &[], None);
        assert_eq!(kinds(&none), [Kind::Exa]);
        assert_eq!(none[0].key(), None);
        assert_eq!(none[0].label(), "Exa（免 key）");

        let all = picked(
            None,
            &[
                ("https://api.deepseek.com", "ds"),
                ("https://api.minimax.cn/anthropic/v1", "sk-cp-1"),
                ("https://api.kimi.ai/coding/v1", "kimi"),
            ],
            Some(" exa "),
        );
        assert_eq!(kinds(&all), [Kind::Kimi, Kind::MiniMax, Kind::Exa]);
        assert_eq!(all[0].endpoint, "https://api.kimi.ai/coding/v1/search");
        assert_eq!(
            all[1].endpoint,
            "https://api.minimax.cn/v1/coding_plan/search"
        );
        assert_eq!(all[2].key(), Some("exa"));
    }

    /// 密钥只发给那家自己的 https 域名；没密钥的不算配过。
    #[test]
    fn a_key_never_goes_to_someone_elses_host() {
        for (base, key) in [
            ("https://api.kimi.com.evil.example/coding/v1", "k"),
            ("https://evil.example/coding/v1", "k"),
            ("http://api.kimi.com/coding/v1", "k"),
            ("https://api.kimi.com:8443/coding/v1", "k"),
            ("https://api.kimi.com/v1", "k"),
            ("https://api.kimi.com/coding/v1", ""),
        ] {
            assert_eq!(
                kinds(&picked(None, &[(base, key)], None)),
                [Kind::Exa],
                "{base}"
            );
        }
    }

    #[test]
    fn minimax_prefers_the_plan_key() {
        let got = picked(
            Some(&["minimax"]),
            &[
                ("https://api.minimaxi.com/v1", "sk-api-1"),
                ("https://api.minimaxi.com/anthropic", "sk-cp-2"),
            ],
            None,
        );
        assert_eq!(got[0].key(), Some("sk-cp-2"));
    }

    /// `sources` 定顺序；没写进去的就是关掉。
    #[test]
    fn configured_order_wins_and_unlisted_sources_are_off() {
        let rows = [("https://api.kimi.com/coding/v1", "k")];
        let got = picked(Some(&["Exa", "kimi", "exa", "bing"]), &rows, None);
        assert_eq!(kinds(&got), [Kind::Exa, Kind::Kimi]);
        assert_eq!(kinds(&picked(Some(&["exa"]), &rows, None)), [Kind::Exa]);
        assert!(picked(Some(&[]), &rows, None).is_empty());
    }

    #[test]
    fn debug_never_prints_the_key() {
        let source = &picked(None, &[], Some("top-secret"))[0];
        assert!(!format!("{source:?}").contains("top-secret"));
    }

    /// 登录了 Grok 才有它，默认垫底；关掉、挪到前面都听配置的。
    #[test]
    fn grok_needs_a_login_and_comes_last_by_default() {
        let load = |sources: Option<&[&str]>| {
            resolve(
                &WebSearchToolConfig {
                    sources: sources.map(|ids| ids.iter().map(|id| id.to_string()).collect()),
                },
                &[],
                None,
                Some(super::super::grok::tests::account("http://127.0.0.1:1")),
                |_| None,
            )
        };
        assert_eq!(kinds(&load(None)), [Kind::Exa, Kind::Grok]);
        assert_eq!(
            kinds(&load(Some(&["grok", "exa"]))),
            [Kind::Grok, Kind::Exa]
        );
        assert_eq!(kinds(&load(Some(&["exa"]))), [Kind::Exa]);
        assert!(picked(Some(&["grok"]), &[], None).is_empty());
    }
}
