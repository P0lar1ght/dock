//! 联网工具：`web_search` + `web_fetch`，登录了 Grok 订阅再加一个 `x_search`（搜 X 上的帖子）。
//! 一颗插件登记，引擎在 `dock-web`。
//!
//! 设置每次调用现读：在设置页改了代理、白名单，填了搜索密钥，下一次调用就生效。

use std::sync::{Arc, Mutex};

use cordis::{plugin, Context, Disposable, Inject, Plugin};
use dock_auth::{AuthManager, GROK_PROVIDER_ID as GROK};
use dock_web::search::{grok, sources, Found, Query, SearchError, Searcher, XQuery};
use dock_web::{fetch_url, Reader, WebFetchParams};
use serde_json::Value;

use crate::names::{AUTH, AUTH_CHANGED, TOOLS};
use crate::tools::registry::{exec_ctx, from_script, own_registered, tool_result, ToolBody, Tools};
use dock_base::types::{ToolCall, ToolResult, ToolSpec};

const FETCH_PARAMS: &str = r#"{"type":"object","properties":{"url":{"type":"string","description":"The URL to fetch content from."}},"required":["url"]}"#;
const SEARCH_PARAMS: &str = r#"{"type":"object","properties":{"query":{"type":"string","description":"The search query to perform."},"allowed_domains":{"type":"array","items":{"type":"string"},"description":"Only return results from these sites (subdomains included)."}},"required":["query"]}"#;

const X_SEARCH_PARAMS: &str = r#"{"type":"object","properties":{"query":{"type":"string","description":"What to look for on X, in natural language."},"allowed_x_handles":{"type":"array","items":{"type":"string"},"description":"Only posts from these accounts (up to 20). Cannot be combined with excluded_x_handles."},"excluded_x_handles":{"type":"array","items":{"type":"string"},"description":"Skip posts from these accounts (up to 20)."},"from_date":{"type":"string","description":"Earliest day, YYYY-MM-DD (UTC)."},"to_date":{"type":"string","description":"First day to leave out, YYYY-MM-DD (UTC): for a single day use the next day."}},"required":["query"]}"#;

/// `[toolset.web_fetch]` → 运行时参数。
pub fn web_fetch_params() -> WebFetchParams {
    WebFetchParams::from_tool_config(&dock_base::config::load_web_fetch_config())
}

pub fn tool_web() -> Plugin {
    plugin("tool-web", Inject::from([TOOLS]), |ctx, _: &()| {
        let tools = ctx.require::<Tools>(TOOLS)?;
        let fetch: ToolBody = Arc::new(|call| Box::pin(web_fetch(call)));
        // 冷却和缓存跟着插件走，各页共用一份。
        let searcher = Arc::new(Searcher::default());
        let search: ToolBody = Arc::new({
            let searcher = searcher.clone();
            move |call| {
                let searcher = searcher.clone();
                Box::pin(async move { web_search(call, &searcher).await })
            }
        });
        own_registered(
            ctx,
            vec![
                tools.register(
                    ToolSpec {
                        name: "web_fetch".into(),
                        description: "Fetch the content of a specific URL and return it as markdown. Fails for authenticated or private URLs (Google Docs, Confluence, Jira, private GitHub repos); use an MCP tool for those. HTTP is upgraded to HTTPS. A long page comes back as its first part plus the path of a file with all of it. PDFs, images and other files are saved and their path is returned.".into(),
                        parameters_json: FETCH_PARAMS.into(),
                    },
                    fetch,
                )?,
                tools.register(
                    ToolSpec {
                        name: "web_search".into(),
                        description: "Search the public web. Returns up to 8 results, each with its URL, title, date when known, and a short excerpt; read the pages that matter with web_fetch. Several search services are tried in turn, so an error means none of them answered, not that nothing exists.".into(),
                        parameters_json: SEARCH_PARAMS.into(),
                    },
                    search,
                )?,
            ],
        )?;

        // 搜 X 要登录着 Grok：没登录时不放进工具表，免得模型去调一个用不了的。
        let registered: Arc<Mutex<Option<Disposable>>> = Arc::default();
        let sync = {
            let (ctx, registered) = (ctx.clone(), registered.clone());
            move || sync_x_search(&ctx, &searcher, &registered)
        };
        sync();
        ctx.on(AUTH_CHANGED, move |provider: &String| {
            if provider == GROK {
                sync();
            }
        })?;
        Ok(Some(Disposable::from_fn(move || {
            if let Some(tool) = registered.lock().unwrap().take() {
                tool.dispose_sync();
            }
        })))
    })
}

/// 登录着的 Grok 账号。每次现查：登录、登出、切账号之后下一次调用就按新的来。
fn grok_account(ctx: &Context) -> Option<grok::Account> {
    let auth = ctx.get::<AuthManager>(AUTH)?;
    let models = auth.cached_models(GROK).map(|m| m.models);
    grok::Account::signed_in(auth.provider(GROK)?, models.as_deref().unwrap_or_default())
}

fn sync_x_search(ctx: &Context, searcher: &Arc<Searcher>, slot: &Mutex<Option<Disposable>>) {
    let mut slot = slot.lock().unwrap();
    match (grok_account(ctx).is_some(), slot.is_some()) {
        (true, false) => {
            let Some(tools) = ctx.get::<Tools>(TOOLS) else {
                return;
            };
            let searcher = searcher.clone();
            let registered = tools.register(
                ToolSpec {
                    name: "x_search".into(),
                    description: "Search posts on X (Twitter): announcements, reactions, first-hand reports, what a given account has said. Returns up to 8 posts, each with its URL, author, date and text. Slower than web_search (about 10 seconds) and spends the user's Grok plan, so use it when posts on X are what you need.".into(),
                    parameters_json: X_SEARCH_PARAMS.into(),
                },
                Arc::new(move |call| {
                    let searcher = searcher.clone();
                    Box::pin(async move { x_search(call, &searcher).await })
                }),
            );
            match registered {
                Ok(tool) => *slot = Some(tool),
                Err(e) => tracing::warn!(error = %e, "failed to register x_search"),
            }
        }
        (false, true) => {
            if let Some(tool) = slot.take() {
                tool.dispose_sync();
            }
        }
        _ => {}
    }
}

fn failed(call: ToolCall, why: impl Into<String>) -> ToolResult {
    ToolResult {
        is_error: true,
        ..tool_result(call, why)
    }
}

async fn web_fetch(call: ToolCall) -> ToolResult {
    let args: Value = serde_json::from_str(&call.arguments).unwrap_or_default();
    let Some(url) = args["url"].as_str().filter(|url| !url.is_empty()) else {
        return failed(call, "Error: url is required");
    };
    let params = web_fetch_params();
    match fetch_url(url, &params).await {
        Ok(page) => {
            let reader = if from_script(&call.id) {
                Reader::Script
            } else {
                Reader::Model { call_id: &call.id }
            };
            let text = page.render(reader, &params).await;
            tool_result(call, text)
        }
        Err(e) => failed(call, e.to_string()),
    }
}

async fn web_search(call: ToolCall, searcher: &Searcher) -> ToolResult {
    let query = search_query(&call.arguments);
    let params = web_fetch_params();
    match searcher
        .search(
            &query,
            &sources::load(exec_ctx().as_ref().and_then(grok_account)),
            params.proxy_endpoint.as_deref(),
        )
        .await
    {
        Ok(found) => tool_result(call, render(query.text(), &query.limits(), &found)),
        Err(SearchError::EmptyQuery) => failed(call, "Error: query is required"),
        Err(e) => failed(call, format!("Error: {e}")),
    }
}

async fn x_search(call: ToolCall, searcher: &Searcher) -> ToolResult {
    let query = match x_query(&call.arguments) {
        Ok(query) => query,
        Err(why) => return failed(call, format!("Error: {why}")),
    };
    let Some(account) = exec_ctx().as_ref().and_then(grok_account) else {
        return failed(call, "Error: 搜 X 要先登录 Grok 订阅（/auth login grok）");
    };
    let params = web_fetch_params();
    match searcher
        .search_x(&query, account, params.proxy_endpoint.as_deref())
        .await
    {
        Ok(found) => tool_result(call, render(query.text(), &query.limits(), &found)),
        Err(SearchError::EmptyQuery) => failed(call, "Error: query is required"),
        Err(e) => failed(call, format!("Error: {e}")),
    }
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

fn x_query(arguments: &str) -> Result<XQuery, String> {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    XQuery::new(
        args["query"].as_str().unwrap_or_default(),
        &strings(&args["allowed_x_handles"]),
        &strings(&args["excluded_x_handles"]),
        args["from_date"].as_str(),
        args["to_date"].as_str(),
    )
}

/// `query`（或 Grok 写法的 `queries[0]`）+ `allowed_domains`。
fn search_query(arguments: &str) -> Query {
    let args: Value = serde_json::from_str(arguments).unwrap_or_default();
    let text = args["query"]
        .as_str()
        .filter(|text| !text.is_empty())
        .or_else(|| args["queries"][0].as_str())
        .unwrap_or_default();
    Query::new(text, &strings(&args["allowed_domains"]))
}

/// 每条第一行是 `N. <地址>`，标题和摘要缩进在下面。各端的搜索卡按这个格式认。
fn render(text: &str, limits: &str, found: &Found) -> String {
    let source = &found.source;
    if found.hits.is_empty() {
        let limits = if limits.is_empty() {
            String::new()
        } else {
            format!(", limited to posts or pages {limits}")
        };
        return format!("No results for {text:?}{limits} (source: {source}).");
    }
    let mut out = format!("Search results for {text:?} (source: {source}):\n");
    for (i, hit) in found.hits.iter().enumerate() {
        out.push_str(&format!("{}. {}\n", i + 1, hit.url));
        let title = match &hit.date {
            Some(date) if hit.title.is_empty() => date.clone(),
            Some(date) => format!("{} · {date}", hit.title),
            None => hit.title.clone(),
        };
        for line in [&title, &hit.snippet] {
            if !line.is_empty() {
                out.push_str(&format!("   {line}\n"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::capability::CapabilityMode;
    use crate::names::CAPABILITY;
    use cordis::Context;
    use dock_web::search::Hit;

    /// 只读子代理（`deep-research` 的 researcher 就是）要能直接调 web_search / web_fetch。
    ///
    /// 只读档挡 `use_tool`（它能派发到写盘的按需工具），所以这两颗一旦改成
    /// `register_deferred`，只读子代理就既看不到、也叫不动它们，联网调研整条断掉。
    #[tokio::test]
    async fn read_only_children_keep_the_web_tools_on_their_sampler() {
        let _env = dock_base::test_env::scoped().home();
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(tool_web(), ()).unwrap().wait().await.unwrap();
        let child = ctx.isolate(CAPABILITY);
        let _cap = child.provide(CAPABILITY, CapabilityMode::ReadOnly).unwrap();
        assert!(
            !CapabilityMode::ReadOnly.allows("use_tool"),
            "前提：只读档不给 use_tool"
        );

        let tools = ctx.require::<Tools>(TOOLS).unwrap();
        let names: Vec<String> = tools
            .specs_for_model_on(&child)
            .into_iter()
            .map(|s| s.name)
            .collect();
        for name in ["web_search", "web_fetch"] {
            assert!(
                names.iter().any(|n| n == name),
                "只读子代理必须直接看得到 {name}：{names:?}"
            );
        }
    }

    #[test]
    fn results_put_the_url_on_the_numbered_line() {
        let query = search_query(r#"{"query":"rust","allowed_domains":["rust-lang.org"]}"#);
        let mut found = Found {
            hits: vec![
                Hit {
                    url: "https://blog.rust-lang.org/".into(),
                    title: "Rust Blog".into(),
                    snippet: "news".into(),
                    date: Some("2025-06-26".into()),
                },
                Hit {
                    url: "https://docs.rs/".into(),
                    ..Hit::default()
                },
            ],
            source: "Exa".into(),
        };
        assert_eq!(
            render(query.text(), &query.limits(), &found),
            "Search results for \"rust\" (source: Exa):\n\
             1. https://blog.rust-lang.org/\n   Rust Blog · 2025-06-26\n   news\n\
             2. https://docs.rs/\n"
        );
        found.hits.clear();
        assert_eq!(
            render(query.text(), &query.limits(), &found),
            "No results for \"rust\", limited to posts or pages on rust-lang.org (source: Exa)."
        );
    }

    #[test]
    fn search_arguments() {
        assert_eq!(search_query(r#"{"queries":["a","b"]}"#).text(), "a");
        assert_eq!(search_query("not json").text(), "");
        assert_ne!(
            search_query(r#"{"query":"a","allowed_domains":["docs.rs"]}"#),
            search_query(r#"{"query":"a"}"#),
            "allowed_domains 要传到搜索里"
        );
    }

    /// 登录了 Grok 才有 `x_search`，登出就收回；只读子代理也直接看得到。
    #[tokio::test]
    async fn x_search_follows_the_grok_login() {
        let _env = dock_base::test_env::scoped().home();
        let ctx = Context::new();
        crate::install_without_llm(&ctx).await.unwrap();
        ctx.plugin(crate::auth::auth_manager(), ())
            .unwrap()
            .wait()
            .await
            .unwrap();
        let store = dock_auth::CredentialStore::for_provider(GROK);
        let provider = Arc::new(dock_auth::GrokProvider::new(store.clone()));
        let _provider = crate::auth::register_provider(&ctx, provider).unwrap();
        ctx.plugin(tool_web(), ()).unwrap().wait().await.unwrap();

        let child = ctx.isolate(CAPABILITY);
        let _cap = child.provide(CAPABILITY, CapabilityMode::ReadOnly).unwrap();
        let offered = || {
            ctx.require::<Tools>(TOOLS)
                .unwrap()
                .specs_for_model_on(&child)
                .iter()
                .any(|s| s.name == "x_search")
        };
        assert!(!offered(), "没登录不该有");

        store
            .save(&dock_auth::Credential {
                schema_version: 1,
                generation: 1,
                email: None,
                issuer: "https://auth.x.ai".into(),
                subject: "user-1".into(),
                client_id: "user-1".into(),
                id_token: "id".into(),
                access_token: "access".into(),
                refresh_token: "refresh".into(),
                expires_at: u64::MAX / 2,
                scopes: vec![],
                saved_at: 0,
                ext_agent_host_id: String::new(),
            })
            .unwrap();
        store.set_active("user-1").unwrap();
        ctx.emit(AUTH_CHANGED, "chatgpt".to_string());
        assert!(!offered(), "别家登录变化不相干");
        ctx.emit(AUTH_CHANGED, GROK.to_string());
        assert!(offered(), "登录后要有");
        ctx.emit(AUTH_CHANGED, GROK.to_string());
        assert!(offered(), "重复通知不会登记两次");

        store.clear_tokens("user-1").unwrap();
        ctx.emit(AUTH_CHANGED, GROK.to_string());
        assert!(!offered(), "登出后要收回");
    }

    #[test]
    fn x_search_arguments() {
        let ok = x_query(
            r#"{"query":"rust","allowed_x_handles":["@rustlang"],"from_date":"2026-09-01"}"#,
        );
        let ok = ok.unwrap();
        assert_eq!(ok.text(), "rust");
        assert_eq!(ok.limits(), "from @rustlang, since 2026-09-01");
        let bad = x_query(r#"{"query":"rust","to_date":"昨天"}"#).unwrap_err();
        assert!(bad.contains("to_date"), "{bad}");
    }
}
