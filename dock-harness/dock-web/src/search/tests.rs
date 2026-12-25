//! 换来源、限流、冷却、缓存。都连本机假服务，不碰外网。

use super::*;
use crate::test_server::{serve, Server};

const EXA_OK: &str = concat!(
    "event: message\n",
    r#"data: {"jsonrpc":"2.0","id":1,"result":{"content":[{"type":"text","text":"Title: Rust Release Notes\nURL: https://doc.rust-lang.org/releases.html\nPublished: 2025-06-26T00:00:00.000Z\nAuthor: N/A\nHighlights:\n# Version 1.88.0\n\nTitle: 正文里的假标题\n- let chains\n---\n\nTitle: Rust Blog\nURL: https://blog.rust-lang.org/\nPublished: N/A\nAuthor: N/A\nHighlights:\nnews"}]}}"#,
    "\n\n"
);
const EXA_LIMITED: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"_meta":{"ai.exa/rateLimited":true},"isError":true,"content":[{"type":"text","text":"You've hit Exa's free MCP rate limit."}]}}"#;
const KIMI_OK: &str = r#"{"search_results":[
    {"title":"作用域规则","url":"https://doc.rust-lang.org/scope.html","snippet":"所有权","content":"","date":""},
    {"title":"重复","url":"https://doc.rust-lang.org/scope.html","snippet":"","date":null},
    {"title":"别的站","url":"https://example.com/rust","snippet":"x","date":"2024-02-29"},
    {"title":"不是网页","url":"javascript:alert(1)","snippet":"x"}]}"#;

fn source(kind: Kind, server: &Server, key: Option<&str>) -> Source {
    Source {
        kind,
        endpoint: server.url("/search"),
        access: key.map_or(Access::Open, |key| Access::Key(key.into())),
    }
}

fn query(text: &str) -> Query {
    Query::new(text, &[])
}

fn why(error: SearchError) -> String {
    error.to_string()
}

#[tokio::test]
async fn exa_results_carry_titles_dates_and_snippets() {
    let server = serve(vec![(200, "", EXA_OK)]).await;
    let found = Searcher::default()
        .search(
            &query("rust"),
            &[source(Kind::Exa, &server, Some("k1"))],
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.source, "Exa");
    assert_eq!(
        found.hits,
        [
            Hit {
                url: "https://doc.rust-lang.org/releases.html".into(),
                title: "Rust Release Notes".into(),
                snippet: "# Version 1.88.0 Title: 正文里的假标题 - let chains".into(),
                date: Some("2025-06-26".into()),
            },
            Hit {
                url: "https://blog.rust-lang.org/".into(),
                title: "Rust Blog".into(),
                snippet: "news".into(),
                date: None,
            },
        ]
    );
    let sent = &server.requests()[0];
    assert!(sent.contains("x-api-key: k1"), "{sent}");
    assert!(sent.contains(r#""query":"rust""#), "{sent}");
}

/// 回归：来源不可用时以前回的是「No results」，模型会当成真的没有。
#[tokio::test]
async fn a_bot_check_page_is_a_failure_not_an_empty_result() {
    let server = serve(vec![(202, "", "<html>anomaly-modal</html>")]).await;
    let error = Searcher::default()
        .search(&query("rust"), &[source(Kind::Exa, &server, None)], None)
        .await
        .unwrap_err();
    let text = why(error);
    assert!(text.contains("不代表没有结果"), "{text}");
    assert!(text.contains("Exa（免 key）"), "{text}");
}

/// 一个来源的密钥不行，同一次调用里换下一个；之后它排到后面，换了密钥又回到前面。
#[tokio::test]
async fn a_bad_key_falls_through_and_a_new_key_is_tried_first_again() {
    let bad = serve(vec![(
        200,
        "",
        r#"{"base_resp":{"status_code":2049,"status_msg":"invalid api key"}}"#,
    )])
    .await;
    let good = serve(vec![(200, "", KIMI_OK)]).await;
    let searcher = Searcher::default();
    let with_key = |key| {
        [
            source(Kind::MiniMax, &bad, Some(key)),
            source(Kind::Kimi, &good, Some("k")),
        ]
    };
    let found = searcher
        .search(&query("一"), &with_key("old"), None)
        .await
        .unwrap();
    assert_eq!(found.source, "Kimi");
    assert_eq!(found.hits.len(), 2, "去重、只留网页：{:?}", found.hits);
    assert_eq!(found.hits[0].date, None);
    assert_eq!(found.hits[1].date.as_deref(), Some("2024-02-29"));

    searcher
        .search(&query("二"), &with_key("old"), None)
        .await
        .unwrap();
    assert_eq!(bad.requests().len(), 1, "歇着的时候不该再先试它");
    searcher
        .search(&query("三"), &with_key("new"), None)
        .await
        .unwrap();
    assert_eq!(bad.requests().len(), 2, "换了密钥就该重新先试");
}

/// 只有一个来源时，出过错也不会把搜索锁死。
#[tokio::test]
async fn a_lone_source_is_retried_even_while_resting() {
    let server = serve(vec![(500, "", "oops"), (200, "", EXA_OK)]).await;
    let sources = [source(Kind::Exa, &server, None)];
    let searcher = Searcher::default();
    let text = why(searcher
        .search(&query("a"), &sources, None)
        .await
        .unwrap_err());
    assert!(text.contains("HTTP 500"), "{text}");
    assert!(searcher.search(&query("a"), &sources, None).await.is_ok());
}

/// 限流两种回法（429 + `Retry-After`、200 里带标记）都原地等一下再试，不算失败。
#[tokio::test]
async fn short_rate_limits_are_waited_out() {
    let server = serve(vec![
        (429, "retry-after: 1\r\n", ""),
        (200, "", EXA_LIMITED),
        (200, "", EXA_OK),
    ])
    .await;
    let started = std::time::Instant::now();
    let found = Searcher::default()
        .search(&query("rust"), &[source(Kind::Exa, &server, None)], None)
        .await
        .unwrap();
    assert_eq!(found.hits.len(), 2);
    assert_eq!(server.requests().len(), 3);
    assert!(started.elapsed() >= Duration::from_secs(2), "没有等够");
}

/// 上游说要等很久：立刻换下一个；没到时间不再去请求它，全失败时说清还要多久。
#[tokio::test]
async fn a_long_retry_after_is_respected() {
    let limited = serve(vec![(429, "retry-after: 300\r\n", "")]).await;
    let good = serve(vec![(200, "", EXA_OK)]).await;
    let kimi = source(Kind::Kimi, &limited, Some("k"));
    let searcher = Searcher::default();
    let found = searcher
        .search(
            &query("a"),
            &[kimi.clone(), source(Kind::Exa, &good, None)],
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.source, "Exa（免 key）");
    let text = why(searcher
        .search(&query("b"), &[kimi], None)
        .await
        .unwrap_err());
    assert!(text.contains("- Kimi：限流，约 29"), "{text}");
    assert_eq!(limited.requests().len(), 1);
}

/// 免 key 时同时最多两个请求在外面，一起来的搜索排着队都能拿到结果。
#[tokio::test]
async fn keyless_searches_queue_instead_of_bursting() {
    let server = serve(vec![(200, "", EXA_OK)]).await;
    let searcher = Searcher::default();
    let sources = [source(Kind::Exa, &server, None)];
    let held = searcher.keyless.acquire_many(2).await.unwrap();
    let query = query("rust");
    let search = searcher.search(&query, &sources, None);
    tokio::pin!(search);
    tokio::select! {
        _ = &mut search => panic!("名额占满时不该发出去"),
        _ = tokio::time::sleep(Duration::from_millis(200)) => {}
    }
    assert!(server.requests().is_empty());
    drop(held);
    assert!(search.await.is_ok());
}

#[tokio::test]
async fn the_same_search_is_answered_from_memory() {
    let server = serve(vec![(200, "", EXA_OK), (500, "", "")]).await;
    let sources = [source(Kind::Exa, &server, None)];
    let searcher = Searcher::default();
    let first = searcher
        .search(&query("rust  notes"), &sources, None)
        .await
        .unwrap();
    let again = searcher
        .search(&query(" rust notes "), &sources, None)
        .await
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(server.requests().len(), 1);
}

/// 一家说没有就再问下一家；都说没有才是「没有结果」，不是报错。
#[tokio::test]
async fn empty_answers_try_the_next_source_and_are_not_errors() {
    let empty = serve(vec![(200, "", r#"{"search_results":[]}"#)]).await;
    let good = serve(vec![(200, "", EXA_OK)]).await;
    let kimi = source(Kind::Kimi, &empty, Some("k"));
    let found = Searcher::default()
        .search(
            &query("a"),
            &[kimi.clone(), source(Kind::Exa, &good, None)],
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.source, "Exa（免 key）");
    let found = Searcher::default()
        .search(&query("a"), &[kimi], None)
        .await
        .unwrap();
    assert!(found.hits.is_empty());
}

/// 限定站点：词里带上 `site:`，来源没照办的结果也筛掉；子域名算在内。
#[tokio::test]
async fn allowed_domains_filter_the_results() {
    let server = serve(vec![(200, "", KIMI_OK)]).await;
    let found = Searcher::default()
        .search(
            &Query::new("所有权", &["https://www.rust-lang.org/".into()]),
            &[source(Kind::Kimi, &server, Some("k"))],
            None,
        )
        .await
        .unwrap();
    let urls: Vec<&str> = found.hits.iter().map(|h| h.url.as_str()).collect();
    assert_eq!(urls, ["https://doc.rust-lang.org/scope.html"]);
    let sent = &server.requests()[0];
    assert!(sent.contains("所有权 site:rust-lang.org"), "{sent}");
}

#[test]
fn domain_limits_match_whole_labels_and_path_segments() {
    let ok = |domain: &str, url: &str| {
        Query::new("q", &[domain.to_string()]).allows(&Url::parse(url).unwrap())
    };
    assert!(ok("docs.rs", "https://docs.rs/tokio"));
    assert!(ok("rust-lang.org", "https://doc.rust-lang.org/book"));
    assert!(!ok("rust-lang.org", "https://evilrust-lang.org/"));
    assert!(ok("vercel.com/docs", "https://vercel.com/docs/cli"));
    assert!(!ok("vercel.com/docs", "https://vercel.com/docs-old"));
}

#[tokio::test]
async fn bad_input_is_said_plainly() {
    let searcher = Searcher::default();
    let server = serve(vec![(200, "", EXA_OK)]).await;
    let sources = [source(Kind::Exa, &server, None)];
    assert_eq!(
        searcher.search(&query("  "), &sources, None).await,
        Err(SearchError::EmptyQuery)
    );
    assert_eq!(
        searcher.search(&query("a"), &[], None).await,
        Err(SearchError::NoSource)
    );
    assert!(server.requests().is_empty());
}

#[test]
fn long_snippets_are_cut_on_characters() {
    let cut = one_line(&"网页 ".repeat(400), 5);
    assert_eq!(cut, "网页 网页…");
    assert_eq!(one_line(" a\n b ", 5), "a b");
}
