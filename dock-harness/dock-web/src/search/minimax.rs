//! MiniMax 套餐的搜索接口（`POST …/v1/coding_plan/search`），和官方 `minimax-coding-plan-mcp`
//! 的 `web_search` 同一个。出错时也回 HTTP 200，成败看 `base_resp.status_code`。

use serde::Deserialize;
use serde_json::json;

use super::{parse, send, Hit, Query, Source, SourceError};

#[derive(Deserialize)]
struct Reply {
    #[serde(default)]
    organic: Vec<Row>,
    #[serde(default)]
    base_resp: Status,
}

#[derive(Deserialize, Default)]
struct Status {
    #[serde(default)]
    status_code: i64,
    #[serde(default)]
    status_msg: String,
}

#[derive(Deserialize)]
struct Row {
    #[serde(default)]
    link: String,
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
            .json(&json!({ "q": query.with_sites() })),
    )
    .await?;
    let reply: Reply = parse(&body)?;
    let Status {
        status_code,
        status_msg,
    } = reply.base_resp;
    match status_code {
        0 => {}
        1002 => return Err(SourceError::RateLimited { retry_after: None }),
        1004 | 2049 => return Err(SourceError::Unauthorized(status_msg)),
        code => return Err(SourceError::Failed(format!("{status_msg}（{code}）"))),
    }
    Ok(reply
        .organic
        .into_iter()
        .map(|row| Hit {
            url: row.link,
            title: row.title,
            snippet: row.snippet,
            date: row.date,
        })
        .collect())
}
