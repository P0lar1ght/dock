//! 网页搜索：几个来源按顺序试，一个限流或出错就在同一次调用里换下一个。
//!
//! 来源从哪来见 [`sources`]。这里管的是怎么用它们：
//!
//! - 限流时上游说等一两秒（Exa 免 key 就是这样）就等一下再试，不急着换。
//! - 出过错的来源排到后面，不是停用：别的都不行时照样试它，单个来源不会把搜索锁死。
//!   只有上游明说了要等多久（`Retry-After`）的，在那之前不去碰它。
//! - 换了密钥就当是新来源，之前的错不算数。
//! - 同样的搜索 15 分钟内直接用上次的结果。

mod exa;
pub mod grok;
mod kimi;
mod minimax;
pub mod sources;

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::Instant;
use url::Url;

use crate::domain::normalize_domain;
pub use grok::XQuery;
pub use sources::{Access, Kind, Source};

/// 一次给模型几条。
pub const MAX_HITS: usize = 8;
/// 每条摘要留多长（字符）。
const MAX_SNIPPET_CHARS: usize = 600;
/// 每个来源一次请求的上限。
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// 限流时愿意原地等的最长时间；更久就换下一个来源。
const SHORT_WAIT: Duration = Duration::from_secs(2);
/// 限流但没说等多久：先等这么久。
const DEFAULT_WAIT: Duration = Duration::from_secs(1);
/// 一个来源在一次搜索里最多请求几次。
const MAX_ATTEMPTS: usize = 3;
/// Exa 免 key 同时最多几个请求：实测 8 个一起发有 5 个被限流。
const KEYLESS_CONCURRENCY: usize = 2;

const COOL_LIMITED: Duration = Duration::from_secs(30);
const COOL_FAILED: Duration = Duration::from_secs(60);
const COOL_UNAUTHORIZED: Duration = Duration::from_secs(10 * 60);

const CACHE_TTL: Duration = Duration::from_secs(15 * 60);
const CACHE_ENTRIES: usize = 64;

/// 一条结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hit {
    pub url: String,
    pub title: String,
    pub snippet: String,
    /// `2026-01-31`；来源没给就是 `None`。
    pub date: Option<String>,
}

/// 搜什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Query {
    text: String,
    /// 只要这些站的（含子域名）；空 = 不限。
    domains: Vec<String>,
}

impl Query {
    pub fn new(text: &str, domains: &[String]) -> Self {
        let mut domains: Vec<String> = domains
            .iter()
            .map(|d| {
                let d = d.trim();
                normalize_domain(d.split_once("://").map_or(d, |(_, rest)| rest))
            })
            .filter(|d| !d.is_empty())
            .collect();
        domains.sort();
        domains.dedup();
        Self {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            domains,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// 限定了哪些站（`on docs.rs`）；没限定是空的。
    pub fn limits(&self) -> String {
        if self.domains.is_empty() {
            String::new()
        } else {
            format!("on {}", self.domains.join(", "))
        }
    }

    /// 发给搜索引擎的词：限定了站就带 `site:`。来源不一定照办，结果回来还要再筛一遍。
    fn with_sites(&self) -> String {
        if self.domains.is_empty() {
            return self.text.clone();
        }
        let sites: Vec<String> = self.domains.iter().map(|d| format!("site:{d}")).collect();
        format!("{} {}", self.text, sites.join(" OR "))
    }

    /// 向来源要几条：限定了站就多要一些，筛掉之后还够用。
    fn wanted(&self) -> usize {
        if self.domains.is_empty() {
            MAX_HITS
        } else {
            MAX_HITS * 2
        }
    }

    fn allows(&self, url: &Url) -> bool {
        if self.domains.is_empty() {
            return true;
        }
        let Some(host) = url.host_str() else {
            return false;
        };
        let host = normalize_domain(host);
        let path = url.path().to_lowercase();
        self.domains.iter().any(|domain| {
            let (site, prefix) = match domain.find('/') {
                Some(i) => domain.split_at(i),
                None => (domain.as_str(), ""),
            };
            let on_site = host == site
                || host
                    .strip_suffix(site)
                    .is_some_and(|rest| rest.ends_with('.'));
            on_site
                && path.strip_prefix(prefix).is_some_and(|rest| {
                    prefix.is_empty() || rest.is_empty() || rest.starts_with('/')
                })
        })
    }
}

/// 只留 http(s) 的、`keep` 点头的，去重，截到 [`MAX_HITS`] 条。
fn tidy(hits: Vec<Hit>, keep: impl Fn(&Url) -> bool) -> Vec<Hit> {
    let mut seen = std::collections::HashSet::new();
    hits.into_iter()
        .filter(|hit| {
            Url::parse(&hit.url)
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && keep(&url))
                && seen.insert(hit.url.clone())
        })
        .take(MAX_HITS)
        .map(|hit| Hit {
            url: hit.url,
            title: one_line(&hit.title, 200),
            snippet: one_line(&hit.snippet, MAX_SNIPPET_CHARS),
            date: hit.date.as_deref().and_then(day),
        })
        .collect()
}

/// 要搜的东西：网页，或者 X 上的帖子。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Ask {
    Web(Query),
    X(XQuery),
}

impl Ask {
    fn text(&self) -> &str {
        match self {
            Self::Web(query) => query.text(),
            Self::X(query) => query.text(),
        }
    }

    fn tidy(&self, hits: Vec<Hit>) -> Vec<Hit> {
        match self {
            Self::Web(query) => tidy(hits, |url| query.allows(url)),
            Self::X(_) => tidy(hits, |_| true),
        }
    }
}

/// 压成一行，超长截断。
fn one_line(text: &str, max_chars: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(max_chars) {
        Some((end, _)) => format!("{}…", flat[..end].trim_end()),
        None => flat,
    }
}

/// `2025-06-26T00:00:00.000Z` → `2025-06-26`；不是日期就不要。
fn day(raw: &str) -> Option<String> {
    let head = raw.trim().get(..10)?;
    let ok = head.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    ok.then(|| head.to_string())
}

/// 一个来源这次为什么没成。
#[derive(Debug, Clone, PartialEq, Eq)]
enum SourceError {
    RateLimited {
        retry_after: Option<Duration>,
    },
    /// 密钥 / 登录无效，或者套餐不含搜索。
    Unauthorized(String),
    Failed(String),
}

impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RateLimited {
                retry_after: Some(wait),
            } => write!(f, "限流，约 {} 秒后恢复", wait.as_secs().max(1)),
            Self::RateLimited { retry_after: None } => write!(f, "限流"),
            Self::Unauthorized(why) => write!(f, "密钥或登录不能用（{why}）"),
            Self::Failed(why) => write!(f, "{why}"),
        }
    }
}

/// 搜到的。`hits` 为空 = 来源答了，但确实没有。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub hits: Vec<Hit>,
    /// 哪个来源答的（给人看的名字）。
    pub source: String,
}

/// 一个来源都没答上来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchError {
    EmptyQuery,
    NoSource,
    Client(String),
    /// `(来源, 原因)`，按试的顺序。
    AllFailed(Vec<(String, String)>),
}

impl fmt::Display for SearchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyQuery => write!(f, "搜索词不能为空"),
            Self::NoSource => write!(
                f,
                "没有可用的搜索来源：[toolset.web_search] sources 里的都关了，或者都没配密钥、没登录"
            ),
            Self::Client(why) => write!(f, "搜索没做成：{why}"),
            Self::AllFailed(failures) => {
                write!(f, "搜索没做成，这不代表没有结果。各来源的情况：")?;
                for (source, why) in failures {
                    write!(f, "\n- {source}：{why}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for SearchError {}

/// 出过错的来源歇到什么时候。
struct Cooling {
    until: Instant,
    /// 上游明说了要等：在那之前不去请求。否则只是排到后面。
    told_to_wait: bool,
    /// 出错时用的密钥 / 账号。换了就不算数了。
    identity: Option<String>,
}

struct Cached {
    at: Instant,
    found: Found,
}

type CacheKey = (Ask, Vec<Kind>);

/// 搜索引擎。一个进程一份：冷却和缓存在里面。
pub struct Searcher {
    cooling: Mutex<HashMap<Kind, Cooling>>,
    cache: Mutex<HashMap<CacheKey, Cached>>,
    /// `(代理, 客户端)`：代理设置变了就重建。
    client: Mutex<Option<(Option<String>, reqwest::Client)>>,
    keyless: Semaphore,
}

impl Default for Searcher {
    fn default() -> Self {
        Self {
            cooling: Mutex::default(),
            cache: Mutex::default(),
            client: Mutex::default(),
            keyless: Semaphore::new(KEYLESS_CONCURRENCY),
        }
    }
}

impl Searcher {
    /// 按 `sources` 的顺序搜。`proxy` 是转发代理（`[toolset.web_fetch] proxy_endpoint`）。
    pub async fn search(
        &self,
        query: &Query,
        sources: &[Source],
        proxy: Option<&str>,
    ) -> Result<Found, SearchError> {
        self.run(Ask::Web(query.clone()), sources, proxy).await
    }

    /// 搜 X 上的帖子。只有 Grok 能做，所以没有别的来源可换。
    pub async fn search_x(
        &self,
        query: &XQuery,
        account: grok::Account,
        proxy: Option<&str>,
    ) -> Result<Found, SearchError> {
        self.run(Ask::X(query.clone()), &[Source::grok(account)], proxy)
            .await
    }

    async fn run(
        &self,
        ask: Ask,
        sources: &[Source],
        proxy: Option<&str>,
    ) -> Result<Found, SearchError> {
        if ask.text().is_empty() {
            return Err(SearchError::EmptyQuery);
        }
        if sources.is_empty() {
            return Err(SearchError::NoSource);
        }
        let key = (ask, sources.iter().map(|s| s.kind).collect());
        if let Some(found) = self.cached(&key) {
            return Ok(found);
        }
        let client = self.client(proxy)?;
        let mut failures = Vec::new();
        let mut nothing = None;
        for (source, blocked) in self.order(sources) {
            if let Some(wait) = blocked {
                let why = SourceError::RateLimited {
                    retry_after: Some(wait),
                };
                failures.push((source.label(), why.to_string()));
                continue;
            }
            match self.ask(&client, source, &key.0).await {
                Ok(hits) => {
                    self.cooling.lock().unwrap().remove(&source.kind);
                    let found = Found {
                        hits: key.0.tidy(hits),
                        source: source.label(),
                    };
                    if !found.hits.is_empty() {
                        self.remember(key, &found);
                        return Ok(found);
                    }
                    // 这家没有，别家也许有。
                    nothing.get_or_insert(found);
                }
                Err(why) => {
                    tracing::warn!(source = source.kind.id(), %why, "web_search source failed");
                    failures.push((source.label(), why.to_string()));
                    self.cool(source, &why);
                }
            }
        }
        nothing.ok_or(SearchError::AllFailed(failures))
    }

    /// 试的顺序：没出过错的在前，歇着的在后。第二项是上游要求还得等多久（不去请求它）。
    fn order<'a>(&self, sources: &'a [Source]) -> Vec<(&'a Source, Option<Duration>)> {
        let now = Instant::now();
        let cooling = self.cooling.lock().unwrap();
        let (mut ready, mut resting) = (Vec::new(), Vec::new());
        for source in sources {
            match cooling
                .get(&source.kind)
                .filter(|c| c.until > now && c.identity.as_deref() == source.access.identity())
            {
                None => ready.push((source, None)),
                Some(c) if c.told_to_wait => resting.push((source, Some(c.until - now))),
                Some(_) => resting.push((source, None)),
            }
        }
        ready.append(&mut resting);
        ready
    }

    fn cool(&self, source: &Source, why: &SourceError) {
        let (wait, told_to_wait) = match why {
            SourceError::RateLimited {
                retry_after: Some(wait),
            } => (*wait, true),
            SourceError::RateLimited { retry_after: None } => (COOL_LIMITED, false),
            SourceError::Unauthorized(_) => (COOL_UNAUTHORIZED, false),
            SourceError::Failed(_) => (COOL_FAILED, false),
        };
        self.cooling.lock().unwrap().insert(
            source.kind,
            Cooling {
                until: Instant::now() + wait,
                told_to_wait,
                identity: source.access.identity().map(str::to_string),
            },
        );
    }

    /// 问一个来源。限流且只要等一小会儿就等，最多 [`MAX_ATTEMPTS`] 次。
    async fn ask(
        &self,
        client: &reqwest::Client,
        source: &Source,
        ask: &Ask,
    ) -> Result<Vec<Hit>, SourceError> {
        // 等的时候也占着名额：别人这时候发只会一起被限。
        let _permit = match (source.kind, &source.access) {
            (Kind::Exa, Access::Open) => self.keyless.acquire().await.ok(),
            _ => None,
        };
        let mut attempt = 1;
        loop {
            let result = match (&source.access, source.kind, ask) {
                (Access::Account(account), _, ask) => grok::search(client, account, ask).await,
                (_, Kind::Kimi, Ask::Web(query)) => kimi::search(client, source, query).await,
                (_, Kind::MiniMax, Ask::Web(query)) => minimax::search(client, source, query).await,
                (_, Kind::Exa, Ask::Web(query)) => exa::search(client, source, query).await,
                (_, Kind::Grok, _) | (_, _, Ask::X(_)) => {
                    Err(SourceError::Failed("这个来源搜不了它".into()))
                }
            };
            match result {
                Err(SourceError::RateLimited { retry_after })
                    if attempt < MAX_ATTEMPTS
                        && retry_after.is_none_or(|wait| wait <= SHORT_WAIT) =>
                {
                    attempt += 1;
                    tokio::time::sleep(retry_after.unwrap_or(DEFAULT_WAIT)).await;
                }
                other => return other,
            }
        }
    }

    fn client(&self, proxy: Option<&str>) -> Result<reqwest::Client, SearchError> {
        let mut slot = self.client.lock().unwrap();
        if let Some((_, client)) = slot.as_ref().filter(|(used, _)| used.as_deref() == proxy) {
            return Ok(client.clone());
        }
        let mut builder = crate::client_builder()
            .user_agent(concat!("dock/", env!("CARGO_PKG_VERSION")))
            .timeout(REQUEST_TIMEOUT)
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(endpoint) = proxy {
            let proxy = reqwest::Proxy::all(endpoint)
                .map_err(|e| SearchError::Client(format!("代理地址不对：{e}")))?;
            builder = builder.proxy(proxy);
        }
        let client = builder
            .build()
            .map_err(|e| SearchError::Client(e.to_string()))?;
        *slot = Some((proxy.map(str::to_string), client.clone()));
        Ok(client)
    }

    fn cached(&self, key: &CacheKey) -> Option<Found> {
        self.cache
            .lock()
            .unwrap()
            .get(key)
            .filter(|c| c.at.elapsed() < CACHE_TTL)
            .map(|c| c.found.clone())
    }

    fn remember(&self, key: CacheKey, found: &Found) {
        let mut cache = self.cache.lock().unwrap();
        cache.retain(|_, c| c.at.elapsed() < CACHE_TTL);
        if cache.len() >= CACHE_ENTRIES {
            let oldest = cache
                .iter()
                .min_by_key(|(_, c)| c.at)
                .map(|(k, _)| k.clone());
            if let Some(oldest) = oldest {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            key,
            Cached {
                at: Instant::now(),
                found: found.clone(),
            },
        );
    }
}

/// 一次请求的结果：状态码、要等多久、正文。
async fn exchange(
    request: reqwest::RequestBuilder,
) -> Result<(u16, Option<Duration>, String), SourceError> {
    let response = request.send().await.map_err(transport)?;
    let status = response.status().as_u16();
    let wait = crate::retry_after(response.headers());
    let body = response.text().await.map_err(transport)?;
    Ok((status, wait, body))
}

/// 发一次请求，按状态码分好类；成功回正文。
async fn send(request: reqwest::RequestBuilder) -> Result<String, SourceError> {
    let (status, wait, body) = exchange(request).await?;
    match status {
        200..=299 => Ok(body),
        429 => Err(SourceError::RateLimited { retry_after: wait }),
        code @ (401 | 403) => Err(SourceError::Unauthorized(format!("HTTP {code}"))),
        code => Err(SourceError::Failed(format!("HTTP {code}"))),
    }
}

/// reqwest 的错误带请求地址；这里的地址是固定的，去掉更短。
fn transport(error: reqwest::Error) -> SourceError {
    SourceError::Failed(if error.is_timeout() {
        "太久没有回应".into()
    } else {
        format!("连不上：{}", error.without_url())
    })
}

fn parse<T: serde::de::DeserializeOwned>(body: &str) -> Result<T, SourceError> {
    serde_json::from_str(body).map_err(|e| SourceError::Failed(format!("回的内容看不懂：{e}")))
}

#[cfg(test)]
mod tests;
