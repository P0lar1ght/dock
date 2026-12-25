//! Kimi Code 套餐的搜索接口（`POST …/coding/v1/search`），和 kimi-cli 的 `SearchWeb` 同一个。

use serde::Deserialize;
use serde_json::json;

use super::{parse, send, Hit, Query, Source, SourceError};

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    search_results: Vec<Row>,
}

#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    snippet: String,
    #[serde(default)]
    date: Option<String>,
}

pub(super) async fn search(
    client: &reqwest::Client,
    source: &Source,
    query: &Query,
) -> Result<Vec<Hit>, SourceError> {
    let body = send(
        client
            .post(&source.endpoint)
            .bearer_auth(source.key().unwrap_or_default())
            .json(&json!({
                "text_query": query.with_sites(),
                // 上游不一定照办（要 5 条回过 20 条），回来还要再截。
                "limit": query.wanted(),
                "enable_page_crawling": false,
                "timeout_seconds": 15,
            })),
    )
    .await?;
    let reply: Reply = parse(&body)?;
    Ok(reply
        .search_results
        .into_iter()
        .map(|row| Hit {
            url: row.url,
            title: row.title,
            snippet: row.snippet,
            date: row.date,
        })
        .collect())
}
