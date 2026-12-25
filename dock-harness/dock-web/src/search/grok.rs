//! Grok 订阅的搜索：让 xAI 服务端去搜，网页（`web_search`）和 X 上的帖子（`x_search`）都行。
//!
//! 和别的来源不同，搜索的是一个模型（`POST …/v1/responses` 带服务端工具），它默认回一段总结。
//! 这里要它按结构逐条回，再拿上游自己列的来源地址核对——模型会改写甚至编地址，对不上的不要。
//!
//! 凭据是登录着的订阅账号：短期 token 每次请求现取，过期了由 provider 换。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use dock_base::auth::{AccountKey, AuthProvider, RemoteModel, Retry};
use serde::Deserialize;
use serde_json::{json, Value};
use url::Url;

use super::{day, exchange, one_line, parse, Ask, Hit, Query, SourceError, MAX_HITS};

/// 模型列表还没拉到时用它。
const DEFAULT_MODEL: &str = "grok-4.3";
/// 模型要搜两三次再整理，实测 7–13 秒。
const TIMEOUT: Duration = Duration::from_secs(60);
/// token 至少还能用这么久，不然先换。
const MIN_VALID: Duration = Duration::from_secs(90);
/// xAI 的上限：一次最多限定几个站 / 几个账号。
const MAX_DOMAINS: usize = 5;
const MAX_HANDLES: usize = 20;

const RULES: &str = "You are a search backend. Return the most relevant results, best first, at most 8. Copy every url exactly as the tool gave it. date: YYYY-MM-DD, or empty when unknown. Never answer the question yourself. If nothing relevant was found, return an empty list.";
const WEB_RULES: &str = "Run the search tool once, twice at most. title: the page title. snippet: what the page says about the query, quoted or closely paraphrased, at most 500 characters.";
// 实测：不说限定已经生效，它会往词里堆无关条件，搜不到东西；说出是哪个账号，它又只做关键词
// 搜索，还拿帖子里的直播链接当地址。
const X_RULES: &str = "Any account and date limits are already applied by the tool: search for the topic alone, in a few plain words, with both keyword and semantic search. If that finds nothing, broaden it once. Each result is one post. url: the post itself (…/status/<id>), never a link inside it. title: the author's display name and @handle. snippet: the text of the post in its original language, at most 500 characters. date: the day it was posted.";

/// 登录着的 Grok 账号，加上搜索用哪个模型。
#[derive(Clone)]
pub struct Account {
    provider: Arc<dyn AuthProvider>,
    key: AccountKey,
    model: String,
    effort: Option<&'static str>,
}

impl Account {
    /// 没登录（或登出了、凭据读不了）就是 `None`。`models` 是这个账号能用的模型。
    pub fn signed_in(provider: Arc<dyn AuthProvider>, models: &[RemoteModel]) -> Option<Self> {
        let account = provider
            .accounts()
            .into_iter()
            .find(|a| a.active && a.signed_in && a.problem.is_none())?
            .account;
        let (model, effort) = pick_model(models);
        Some(Self {
            provider,
            key: account,
            model,
            effort,
        })
    }

    pub(super) fn id(&self) -> &str {
        &self.key.client_id
    }

    pub(super) fn endpoint(&self) -> String {
        let base = self.provider.api_base().unwrap_or("https://api.x.ai/v1");
        format!("{}/responses", base.trim_end_matches('/'))
    }

    /// 发一次。token 不好使了就换一份重发，只换一次。
    async fn post(&self, client: &reqwest::Client, body: &Value) -> Result<String, SourceError> {
        let refused = |e: dock_base::auth::AuthError| SourceError::Unauthorized(e.message());
        let mut lease = self
            .provider
            .lease(&self.key, MIN_VALID)
            .await
            .map_err(refused)?;
        let mut renewed = false;
        loop {
            let (status, wait, text) = exchange(
                client
                    .post(self.endpoint())
                    .timeout(TIMEOUT)
                    .bearer_auth(&lease.bearer)
                    .json(body),
            )
            .await?;
            match status {
                200..=299 => return Ok(text),
                429 => return Err(SourceError::RateLimited { retry_after: wait }),
                401 | 403 if !renewed && self.provider.token_rejected(status, text.as_bytes()) => {
                    match self
                        .provider
                        .on_unauthorized(&lease)
                        .await
                        .map_err(refused)?
                    {
                        Retry::WithLease(fresh) => {
                            lease = fresh;
                            renewed = true;
                        }
                        Retry::GiveUp => {
                            return Err(SourceError::Unauthorized("登录失效，要重新登录".into()))
                        }
                    }
                }
                401 | 403 => {
                    return Err(SourceError::Unauthorized(format!(
                        "HTTP {status} {}",
                        upstream_message(&text)
                    )))
                }
                _ => {
                    return Err(SourceError::Failed(format!(
                        "HTTP {status} {}",
                        upstream_message(&text)
                    )))
                }
            }
        }
    }
}

/// 挑一个能关掉推理的（搜索次数最少、最快）；没有就用最低一档推理。
fn pick_model(models: &[RemoteModel]) -> (String, Option<&'static str>) {
    for effort in ["none", "low"] {
        let found = models.iter().find(|m| {
            m.reasoning_efforts
                .as_ref()
                .is_some_and(|all| all.iter().any(|e| e == effort))
                // 多代理的那个一次派好几个模型出去，又慢又贵。
                && !m.slug.contains("multi-agent")
        });
        if let Some(model) = found {
            return (model.slug.clone(), Some(effort));
        }
    }
    (DEFAULT_MODEL.into(), Some("none"))
}

fn upstream_message(body: &str) -> String {
    let value: Value = serde_json::from_str(body).unwrap_or_default();
    let text = value["error"]
        .as_str()
        .or_else(|| value["error"]["message"].as_str())
        .unwrap_or(body);
    one_line(text, 200)
}

/// 在 X 上搜什么。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct XQuery {
    text: String,
    /// 只看 / 不看这些账号（不带 `@`）。
    only: Vec<String>,
    except: Vec<String>,
    /// `YYYY-MM-DD`；从这天起，到这天为止（不含）。
    from: Option<String>,
    to: Option<String>,
}

impl XQuery {
    /// 写法不对就说清楚：xAI 遇到不认识的日期会悄悄当没写，结果就不是用户要的那段时间。
    pub fn new(
        text: &str,
        only: &[String],
        except: &[String],
        from: Option<&str>,
        to: Option<&str>,
    ) -> Result<Self, String> {
        let handles = |list: &[String]| -> Vec<String> {
            list.iter()
                .map(|h| h.trim().trim_start_matches('@').to_string())
                .filter(|h| !h.is_empty())
                .collect()
        };
        let (only, except) = (handles(only), handles(except));
        if !only.is_empty() && !except.is_empty() {
            return Err("allowed_x_handles 和 excluded_x_handles 只能写一个".into());
        }
        if only.len().max(except.len()) > MAX_HANDLES {
            return Err(format!("一次最多写 {MAX_HANDLES} 个账号"));
        }
        let date = |name: &str, raw: Option<&str>| match raw.map(str::trim) {
            None | Some("") => Ok(None),
            Some(raw) => match day(raw).filter(|d| d == raw) {
                Some(day) => Ok(Some(day)),
                None => Err(format!("{name} 要写成 YYYY-MM-DD，收到的是 {raw:?}")),
            },
        };
        Ok(Self {
            text: text.split_whitespace().collect::<Vec<_>>().join(" "),
            only,
            except,
            from: date("from_date", from)?,
            to: date("to_date", to)?,
        })
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// 限定了什么（`from @a, since 2026-09-01`）；没限定是空的。搜不到时说给模型听：
    /// 账号改了名、那段时间没发过，都会是零条。
    pub fn limits(&self) -> String {
        let accounts = |all: &[String]| {
            all.iter()
                .map(|h| format!("@{h}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let mut parts = Vec::new();
        if !self.only.is_empty() {
            parts.push(format!("from {}", accounts(&self.only)));
        }
        if !self.except.is_empty() {
            parts.push(format!("not from {}", accounts(&self.except)));
        }
        if let Some(day) = &self.from {
            parts.push(format!("since {day}"));
        }
        if let Some(day) = &self.to {
            parts.push(format!("before {day}"));
        }
        parts.join(", ")
    }

    fn tool(&self) -> Value {
        let mut tool = json!({ "type": "x_search" });
        for (name, list) in [
            ("allowed_x_handles", &self.only),
            ("excluded_x_handles", &self.except),
        ] {
            if !list.is_empty() {
                tool[name] = json!(list);
            }
        }
        for (name, date) in [("from_date", &self.from), ("to_date", &self.to)] {
            if let Some(date) = date {
                tool[name] = json!(date);
            }
        }
        tool
    }
}

/// 限定的站太多、或限到了路径，上游接不住，就写进搜索词；结果回来还要再筛。
fn web_tool(query: &Query) -> (Value, String) {
    let plain =
        query.domains.len() <= MAX_DOMAINS && !query.domains.iter().any(|d| d.contains('/'));
    if query.domains.is_empty() {
        (json!({ "type": "web_search" }), query.text.clone())
    } else if plain {
        (
            json!({ "type": "web_search", "filters": { "allowed_domains": query.domains } }),
            query.text.clone(),
        )
    } else {
        (json!({ "type": "web_search" }), query.with_sites())
    }
}

fn request(account: &Account, ask: &Ask) -> Value {
    let (tool, text, rules) = match ask {
        Ask::Web(query) => {
            let (tool, text) = web_tool(query);
            (tool, text, WEB_RULES)
        }
        Ask::X(query) => (query.tool(), query.text.clone(), X_RULES),
    };
    let field = json!({ "type": "string" });
    let mut body = json!({
        "model": account.model,
        "store": false,
        "input": [
            { "role": "system", "content": format!("{RULES} {rules}") },
            { "role": "user", "content": text },
        ],
        "tools": [tool],
        "include": ["no_inline_citations"],
        "text": { "format": {
            "type": "json_schema",
            "name": "results",
            "strict": true,
            "schema": {
                "type": "object",
                "additionalProperties": false,
                "required": ["results"],
                "properties": { "results": {
                    "type": "array",
                    "maxItems": MAX_HITS,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["url", "title", "snippet", "date"],
                        "properties": { "url": field, "title": field, "snippet": field, "date": field },
                    },
                } },
            },
        } },
    });
    if let Some(effort) = account.effort {
        body["reasoning"] = json!({ "effort": effort });
    }
    body
}

pub(super) async fn search(
    client: &reqwest::Client,
    account: &Account,
    ask: &Ask,
) -> Result<Vec<Hit>, SourceError> {
    let body = account.post(client, &request(account, ask)).await?;
    hits(&parse(&body)?)
}

#[derive(Deserialize)]
struct Results {
    results: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    url: String,
    title: String,
    snippet: String,
    date: String,
}

fn hits(reply: &Value) -> Result<Vec<Hit>, SourceError> {
    let output = reply["output"].as_array().map_or(&[][..], Vec::as_slice);
    let texts = || {
        output
            .iter()
            .filter(|item| item["type"] == "message")
            .flat_map(|item| item["content"].as_array().into_iter().flatten())
    };
    let Some(text) = texts().filter_map(|c| c["text"].as_str()).next_back() else {
        let why = reply["error"]["message"].as_str().unwrap_or("没有回结果");
        return Err(SourceError::Failed(one_line(why, 200)));
    };
    let rows = parse::<Results>(text)?.results;

    // 上游自己说的地址：答案后面的引用，和每次搜索列出来的来源。
    let mut real = Sources::default();
    for citation in texts().flat_map(|c| c["annotations"].as_array().into_iter().flatten()) {
        real.add(&citation["url"]);
    }
    for action in output.iter().map(|item| &item["action"]) {
        real.add(&action["url"]);
        for source in action["sources"].as_array().into_iter().flatten() {
            real.add(&source["url"]);
        }
    }

    let found = !rows.is_empty();
    let hits: Vec<Hit> = rows
        .into_iter()
        .filter_map(|row| {
            Some(Hit {
                url: real.check(&row.url)?,
                title: row.title,
                snippet: row.snippet,
                date: Some(row.date),
            })
        })
        .collect();
    if found && hits.is_empty() {
        return Err(SourceError::Failed("回的地址和它自己的来源都对不上".into()));
    }
    Ok(hits)
}

/// 上游真的给过的地址。键去掉了查询串和 `#` 后面的。
#[derive(Default)]
struct Sources(HashMap<String, Vec<String>>);

impl Sources {
    fn add(&mut self, url: &Value) {
        let Some(url) = url.as_str() else { return };
        if let Some(key) = page_key(url) {
            let all = self.0.entry(key).or_default();
            if !all.iter().any(|known| known == url) {
                all.push(url.to_string());
            }
        }
    }

    /// 模型写的地址 → 能给人用的地址；没这回事就是 `None`。
    fn check(&self, url: &str) -> Option<String> {
        let all = self.0.get(&page_key(url)?)?;
        // 帖子认的是编号：上游给 `x.com/i/status/…`，模型写成带作者的，更好读。
        if post_id(url).is_some() || all.iter().any(|known| known == url) {
            return Some(url.to_string());
        }
        // 同一页，模型把 `?id=…` 之类弄丢了：用上游的原样。有好几个就分不清是哪个，不要。
        match all.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        }
    }
}

fn page_key(raw: &str) -> Option<String> {
    if let Some(id) = post_id(raw) {
        return Some(format!("post {id}"));
    }
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?.trim_start_matches("www.");
    Some(format!("{host}{}", url.path().trim_end_matches('/')))
}

/// `https://x.com/<谁>/status/<编号>` 里的编号。
fn post_id(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let host = url.host_str()?.trim_start_matches("www.");
    if !matches!(host, "x.com" | "twitter.com") {
        return None;
    }
    let mut parts = url.path_segments()?.skip_while(|part| *part != "status");
    parts.next()?;
    let id = parts.next()?;
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_string())
}

#[cfg(test)]
pub(super) mod tests;
