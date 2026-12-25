//! Exa 的托管 MCP（`https://mcp.exa.ai/mcp`）的 `web_search_exa`。不填密钥也能用，额度共享、
//! 并发低；填了 `x-api-key` 走自己的额度。它不要求先握手，一次 `tools/call` 就够。

use serde::Deserialize;
use serde_json::{json, Value};

use super::{one_line, parse, send, Hit, Query, Source, SourceError};

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    result: CallResult,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize, Default)]
struct CallResult {
    #[serde(default)]
    content: Vec<Block>,
    #[serde(default, rename = "isError")]
    is_error: bool,
    #[serde(default, rename = "_meta")]
    meta: Value,
}

#[derive(Deserialize)]
struct Block {
    #[serde(default)]
    text: String,
}

pub(super) async fn search(
    client: &reqwest::Client,
    source: &Source,
    query: &Query,
) -> Result<Vec<Hit>, SourceError> {
    let mut request = client
        .post(&source.endpoint)
        .header("accept", "application/json, text/event-stream")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "web_search_exa",
                "arguments": { "query": query.with_sites(), "numResults": query.wanted() },
            },
        }));
    if let Some(key) = source.key() {
        request = request.header("x-api-key", key);
    }
    let body = send(request).await?;
    let reply: Reply = parse(event_data(&body))?;
    if let Some(error) = reply.error {
        let why = error["message"].as_str().unwrap_or("请求被拒");
        return Err(SourceError::Failed(one_line(why, 200)));
    }
    let text: String = reply
        .result
        .content
        .into_iter()
        .map(|block| block.text)
        .collect::<Vec<_>>()
        .join("\n");
    if reply.result.is_error {
        // 限流有两种回法：HTTP 429，或者 200 里带这个标记。
        if reply.result.meta["ai.exa/rateLimited"] == true {
            return Err(SourceError::RateLimited { retry_after: None });
        }
        return Err(SourceError::Failed(one_line(&text, 200)));
    }
    Ok(hits(&text))
}

/// 回的是 SSE（一条 `data: {…}`）或直接一段 JSON。
fn event_data(body: &str) -> &str {
    body.lines()
        .find_map(|line| line.strip_prefix("data:"))
        .unwrap_or(body)
        .trim()
}

/// 每条是一段文字：`Title:` / `URL:` / `Published:` / `Author:` / `Highlights:`，之间隔一行 `---`。
/// 正文里也可能有以 `Title:` 开头的行，所以「下一行是 `URL: http`」才算新的一条。
fn hits(text: &str) -> Vec<Hit> {
    let mut hits: Vec<Hit> = Vec::new();
    let mut in_body = false;
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        if let Some(title) = line.strip_prefix("Title:") {
            if let Some(url) = lines
                .peek()
                .and_then(|next| next.strip_prefix("URL:"))
                .map(str::trim)
                .filter(|url| url.starts_with("http"))
            {
                hits.push(Hit {
                    url: url.to_string(),
                    title: known(title).unwrap_or_default(),
                    ..Hit::default()
                });
                in_body = false;
                lines.next();
                continue;
            }
        }
        let Some(hit) = hits.last_mut() else {
            continue;
        };
        if in_body {
            if line.trim() != "---" {
                hit.snippet.push_str(line);
                hit.snippet.push('\n');
            }
        } else if let Some(date) = line.strip_prefix("Published:") {
            hit.date = known(date);
        } else if line.starts_with("Highlights:") || line.starts_with("Text:") {
            in_body = true;
        }
    }
    hits
}

/// Exa 用 `N/A` 表示没有。
fn known(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty() && value != "N/A").then(|| value.to_string())
}
