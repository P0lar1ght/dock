//! Grok 搜索：请求长什么样、地址怎么核对、token 过期怎么换。连本机假服务，不碰外网。

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use dock_base::auth::{
    AccountSummary, AuthError, AuthFuture, Lease, LoginRequest, LoginUi, LogoutOutcome,
    ProviderInfo, WirePolicy,
};

use super::super::{Found, SearchError, Searcher, Source};
use super::*;
use crate::test_server::serve;

/// 登录着一个账号的假 provider；每换一次 token，代数加一。
struct FakeProvider {
    base: String,
    signed_in: bool,
    generation: AtomicU64,
    policy: WirePolicy,
}

fn account_key() -> AccountKey {
    AccountKey {
        provider: "grok".into(),
        subject: "user-1".into(),
        client_id: "user-1".into(),
    }
}

impl FakeProvider {
    fn new(base: &str, signed_in: bool) -> Arc<Self> {
        Arc::new(Self {
            base: base.into(),
            signed_in,
            generation: AtomicU64::new(1),
            policy: WirePolicy::default(),
        })
    }

    fn current(&self) -> Lease {
        let generation = self.generation.load(Ordering::SeqCst);
        Lease {
            bearer: format!("token-{generation}"),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
            generation,
            account: account_key(),
        }
    }
}

impl AuthProvider for FakeProvider {
    fn id(&self) -> &'static str {
        "grok"
    }
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            display_name: "Grok",
            usage_url: None,
        }
    }
    fn wire_policy(&self) -> &WirePolicy {
        &self.policy
    }
    fn api_base(&self) -> Option<&str> {
        Some(&self.base)
    }
    fn login<'a>(
        &'a self,
        _ui: &'a dyn LoginUi,
        _req: LoginRequest,
    ) -> AuthFuture<'a, Result<AccountKey, AuthError>> {
        unimplemented!()
    }
    fn accounts(&self) -> Vec<AccountSummary> {
        vec![AccountSummary {
            account: account_key(),
            email: None,
            signed_in: self.signed_in,
            plan_usage: true,
            expires_at: 0,
            active: true,
            problem: None,
        }]
    }
    fn active_account(&self) -> Option<AccountKey> {
        Some(account_key())
    }
    fn set_active(&self, _account_id: &str) -> Result<AccountKey, AuthError> {
        unimplemented!()
    }
    fn lease<'a>(
        &'a self,
        _acct: &'a AccountKey,
        _min_valid: Duration,
    ) -> AuthFuture<'a, Result<Lease, AuthError>> {
        Box::pin(async { Ok(self.current()) })
    }
    /// 和真的一样：xAI 的 token 失效回的是 403。
    fn token_rejected(&self, status: u16, body: &[u8]) -> bool {
        status == 403 && String::from_utf8_lossy(body).contains("bad-credentials")
    }
    fn on_unauthorized<'a>(
        &'a self,
        _lease: &'a Lease,
    ) -> AuthFuture<'a, Result<Retry, AuthError>> {
        Box::pin(async {
            self.generation.fetch_add(1, Ordering::SeqCst);
            Ok(Retry::WithLease(self.current()))
        })
    }
    fn logout<'a>(
        &'a self,
        _acct: &'a AccountKey,
        _revoke: bool,
    ) -> AuthFuture<'a, Result<LogoutOutcome, AuthError>> {
        unimplemented!()
    }
    fn models<'a>(
        &'a self,
        _acct: &'a AccountKey,
    ) -> AuthFuture<'a, Result<Vec<RemoteModel>, AuthError>> {
        unimplemented!()
    }
    fn classify(&self, _status: u16, _body: &[u8]) -> Option<AuthError> {
        None
    }
}

pub(in crate::search) fn account(base: &str) -> Account {
    Account::signed_in(FakeProvider::new(base, true), &[]).unwrap()
}

/// 上游的回应：答案里的几条，加上它自己列的来源。
fn reply(rows: &[(&str, &str)], cited: &[&str], searched: &[&str]) -> &'static str {
    let rows: Vec<Value> = rows
        .iter()
        .map(|(url, title)| json!({ "url": url, "title": title, "snippet": "s", "date": "2026-09-30" }))
        .collect();
    let body = json!({ "output": [
        { "type": "web_search_call", "action": {
            "type": "search",
            "sources": searched.iter().map(|url| json!({ "type": "url", "url": url })).collect::<Vec<_>>(),
        } },
        { "type": "reasoning", "encrypted_content": "x" },
        { "type": "message", "content": [{
            "type": "output_text",
            "text": json!({ "results": rows }).to_string(),
            "annotations": cited.iter().map(|url| json!({ "type": "url_citation", "url": url })).collect::<Vec<_>>(),
        }] },
    ] });
    Box::leak(body.to_string().into_boxed_str())
}

fn urls(found: &Found) -> Vec<&str> {
    found.hits.iter().map(|hit| hit.url.as_str()).collect()
}

/// 发出去的正文。
fn sent(raw: &str) -> Value {
    serde_json::from_str(raw.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// 模型写的地址要拿上游的来源核对：编的不要，弄丢 `?id=` 的换回原样，分不清的不要。
#[tokio::test]
async fn invented_links_are_dropped_and_mangled_ones_repaired() {
    let body = reply(
        &[
            ("https://a.dev/exact?id=1", "原样"),
            ("https://www.a.dev/lost/", "丢了查询串"),
            ("https://a.dev/twins", "有两个，分不清"),
            ("https://made.up/page", "编的"),
            ("https://b.dev/only-searched", "只在搜索来源里"),
        ],
        &["https://a.dev/exact?id=1", "https://a.dev/lost?id=131"],
        &[
            "https://b.dev/only-searched",
            "https://a.dev/twins?v=1",
            "https://a.dev/twins?v=2",
        ],
    );
    let server = serve(vec![(200, "", body)]).await;
    let found = Searcher::default()
        .search(
            &Query::new("rust", &[]),
            &[Source::grok(account(&server.url("/v1")))],
            None,
        )
        .await
        .unwrap();
    assert_eq!(found.source, "Grok");
    assert_eq!(
        urls(&found),
        [
            "https://a.dev/exact?id=1",
            "https://a.dev/lost?id=131",
            "https://b.dev/only-searched",
        ]
    );
    assert_eq!(found.hits[0].date.as_deref(), Some("2026-09-30"));

    let raw = &server.requests()[0];
    assert!(raw.starts_with("POST /v1/responses "), "{raw}");
    assert!(raw.contains("authorization: Bearer token-1"), "{raw}");
    let body = sent(raw);
    assert_eq!(body["tools"], json!([{ "type": "web_search" }]));
    assert_eq!(body["store"], false);
    assert_eq!(body["model"], DEFAULT_MODEL);
}

/// 一条都对不上：说出来，不能当成「没有结果」。
#[tokio::test]
async fn results_without_any_real_source_are_an_error() {
    let server = serve(vec![(
        200,
        "",
        reply(&[("https://made.up/", "x")], &[], &[]),
    )])
    .await;
    let error = Searcher::default()
        .search(
            &Query::new("rust", &[]),
            &[Source::grok(account(&server.url("/v1")))],
            None,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("对不上"), "{error}");
}

/// X 的帖子按编号核对：上游给 `x.com/i/status/…`，模型写成带作者的，是同一条。
#[tokio::test]
async fn x_posts_are_matched_by_id_and_filters_reach_the_tool() {
    let body = reply(
        &[
            ("https://x.com/rustlang/status/101", "Rust @rustlang"),
            ("https://x.com/rustlang/status/999", "编的"),
        ],
        &["https://x.com/i/status/101"],
        &[],
    );
    let server = serve(vec![(200, "", body)]).await;
    let query = XQuery::new(
        " new  release ",
        &["@rustlang".into()],
        &[],
        Some("2026-09-01"),
        Some("2026-10-01"),
    )
    .unwrap();
    let searcher = Searcher::default();
    let found = searcher
        .search_x(&query, account(&server.url("/v1")), None)
        .await
        .unwrap();
    assert_eq!(urls(&found), ["https://x.com/rustlang/status/101"]);
    let body = sent(&server.requests()[0]);
    assert_eq!(
        body["tools"],
        json!([{
            "type": "x_search",
            "allowed_x_handles": ["rustlang"],
            "from_date": "2026-09-01",
            "to_date": "2026-10-01",
        }])
    );
    assert_eq!(body["input"][1]["content"], "new release");

    // 同样的词，搜网页和搜 X 不能共用上次的结果。
    let web = searcher
        .search(
            &Query::new("new release", &[]),
            &[Source::grok(account(&server.url("/v1")))],
            None,
        )
        .await;
    assert!(web.is_ok());
    assert_eq!(server.requests().len(), 2);
}

/// token 失效（xAI 回 403）：换一份重发一次；还不行就报登录的问题。
#[tokio::test]
async fn a_rejected_token_is_renewed_once() {
    const REJECTED: &str = r#"{"code":"unauthenticated:bad-credentials","error":"bad token"}"#;
    let ok = reply(&[], &[], &[]);
    let server = serve(vec![(403, "", REJECTED), (200, "", ok)]).await;
    let sources = [Source::grok(account(&server.url("/v1")))];
    let found = Searcher::default()
        .search(&Query::new("rust", &[]), &sources, None)
        .await
        .unwrap();
    assert!(found.hits.is_empty(), "空列表就是没有结果");
    assert!(server.requests()[1].contains("Bearer token-2"));

    let server = serve(vec![(403, "", REJECTED)]).await;
    let sources = [Source::grok(account(&server.url("/v1")))];
    let error = Searcher::default()
        .search(&Query::new("rust", &[]), &sources, None)
        .await
        .unwrap_err();
    assert!(matches!(error, SearchError::AllFailed(_)));
    assert!(error.to_string().contains("bad token"), "{error}");
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn signed_out_accounts_are_not_a_source() {
    assert!(Account::signed_in(FakeProvider::new("http://x", false), &[]).is_none());
}

#[test]
fn the_model_that_can_skip_reasoning_is_preferred() {
    let model = |slug: &str, efforts: Option<&[&str]>| RemoteModel {
        slug: slug.into(),
        reasoning_efforts: efforts.map(|all| all.iter().map(|e| e.to_string()).collect()),
        ..RemoteModel::default()
    };
    let multi = model("grok-9-multi-agent", Some(&["none", "low"]));
    let plain = model("grok-a", None);
    let low = model("grok-b", Some(&["low", "high"]));
    let none = model("grok-c", Some(&["none", "low"]));
    let pick =
        |all: &[&RemoteModel]| pick_model(&all.iter().map(|m| (*m).clone()).collect::<Vec<_>>());
    assert_eq!(
        pick(&[&multi, &plain, &low, &none]),
        ("grok-c".into(), Some("none"))
    );
    assert_eq!(
        pick(&[&multi, &plain, &low]),
        ("grok-b".into(), Some("low"))
    );
    assert_eq!(pick(&[]), (DEFAULT_MODEL.into(), Some("none")));
}

/// 上游一次最多限 5 个站、只认域名；超出的写进搜索词。
#[test]
fn domain_limits_go_to_the_tool_when_it_can_take_them() {
    let domains = |n: usize| (0..n).map(|i| format!("s{i}.dev")).collect::<Vec<_>>();
    let (tool, text) = web_tool(&Query::new("q", &domains(2)));
    assert_eq!(
        tool["filters"]["allowed_domains"],
        json!(["s0.dev", "s1.dev"])
    );
    assert_eq!(text, "q");
    for query in [
        Query::new("q", &domains(6)),
        Query::new("q", &["vercel.com/docs".into()]),
    ] {
        let (tool, text) = web_tool(&query);
        assert!(tool["filters"].is_null());
        assert!(text.contains("site:"), "{text}");
    }
}

/// xAI 会悄悄忽略写错的日期，所以在这里就拦下来。
#[test]
fn wrong_dates_and_handles_are_refused() {
    let new = |only: &[&str], except: &[&str], from: Option<&str>| {
        let list = |all: &[&str]| all.iter().map(|h| h.to_string()).collect::<Vec<_>>();
        XQuery::new("q", &list(only), &list(except), from, None)
    };
    assert!(new(&["@a"], &[], Some("2026-09-01")).is_ok());
    assert!(new(&[], &[], Some("")).is_ok());
    for bad in ["2026-9-1", "2026-09-01T00:00:00Z", "yesterday"] {
        assert!(
            new(&[], &[], Some(bad)).unwrap_err().contains("YYYY-MM-DD"),
            "{bad}"
        );
    }
    assert!(new(&["a"], &["b"], None).is_err());
    assert!(new(&["a"; 21], &[], None).is_err());
}
