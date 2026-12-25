//! Fetch pipeline copied from Grok `web_fetch/client.rs`:
//! `validate_url`, `upgrade_to_https`, same-host redirect `fetch_url`, htmd.

use std::time::Duration;

use dock_base::tool_output;
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, USER_AGENT};
use url::Url;

use super::body::Body;
use super::config::{WebFetchParams, MAX_REDIRECTS, MAX_URL_LENGTH, USER_AGENT_STRING};
use super::domain::DomainMatcher;
use super::error::WebFetchError;
use super::http::HttpClient;
use super::ssrf::{self, check_ssrf};

/// 对方要求等的时间不超过它就等一次再取；更久就把状态交给模型。
const MAX_RETRY_WAIT: Duration = Duration::from_secs(10);

enum FetchResult {
    Content {
        body: Vec<u8>,
        content_type: String,
        final_url: String,
        status_code: u16,
        /// 对方忙、要求等多久再来（429 / 503 带的 `Retry-After`）。
        retry_after: Option<Duration>,
    },
    CrossHostRedirect {
        original_host: String,
        redirect_url: String,
    },
}

/// Validates URL scheme, length, credentials, and hostname labels.
fn validate_url(raw: &str) -> Result<Url, WebFetchError> {
    if raw.len() > MAX_URL_LENGTH {
        return Err(WebFetchError::UrlTooLong {
            max: MAX_URL_LENGTH,
        });
    }

    let parsed = Url::parse(raw)?;

    match parsed.scheme() {
        "http" | "https" => {}
        scheme => {
            return Err(WebFetchError::UnsupportedScheme {
                scheme: scheme.to_string(),
            });
        }
    }

    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(WebFetchError::CredentialsInUrl);
    }

    if let Some(host) = parsed.host_str() {
        if host.split('.').count() < 2 && !ssrf::is_explicit_local_host(host) {
            return Err(WebFetchError::SingleLabelHost {
                host: host.to_string(),
            });
        }
    }

    Ok(parsed)
}

/// Upgrade `http://` to `https://`, except for explicit loopback hosts.
fn upgrade_to_https(url: &mut Url) {
    if url.scheme() != "http" {
        return;
    }
    if let Some(host) = url.host_str() {
        if ssrf::is_explicit_local_host(host) {
            return;
        }
    }
    let _ = url.set_scheme("https");
}

/// Fetch a URL with manual same-host redirect handling.
async fn fetch_hops(
    client: &reqwest::Client,
    url: &Url,
    max_content_length: usize,
    allow_local: bool,
    via_proxy: bool,
) -> Result<FetchResult, WebFetchError> {
    let mut current_url = url.clone();
    let mut hops = 0;
    let mut waited = false;

    loop {
        check_ssrf(&current_url, allow_local, via_proxy).await?;

        let mut resp = client
            .get(current_url.as_str())
            .header(USER_AGENT, USER_AGENT_STRING)
            .header(
                ACCEPT,
                "text/markdown,text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
            )
            .header(ACCEPT_LANGUAGE, "en-US,en;q=0.9")
            .send()
            .await?;

        let status = resp.status();

        if status.is_redirection() {
            hops += 1;
            if hops > MAX_REDIRECTS {
                return Err(WebFetchError::TooManyRedirects { max: MAX_REDIRECTS });
            }

            if let Some(location) = resp.headers().get("location") {
                let location_str = location.to_str().unwrap_or("");
                let mut next_url = current_url
                    .join(location_str)
                    .map_err(|e| WebFetchError::InvalidRedirect(format!("{e}")))?;
                if is_same_host(&current_url, &next_url) {
                    upgrade_to_https(&mut next_url);
                    current_url = next_url;
                    continue;
                }
                return Ok(FetchResult::CrossHostRedirect {
                    original_host: current_url.host_str().unwrap_or("unknown").to_string(),
                    redirect_url: next_url.to_string(),
                });
            }
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let final_url = resp.url().to_string();
        let status_code = status.as_u16();
        let retry_after = matches!(status_code, 429 | 503)
            .then(|| crate::retry_after(resp.headers()))
            .flatten();
        if let Some(wait) = retry_after.filter(|wait| !waited && *wait <= MAX_RETRY_WAIT) {
            waited = true;
            tokio::time::sleep(wait).await;
            continue;
        }
        // 边下边数，超了就断开：几个 GB 的文件不该先下完再说太大。
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await? {
            if body.len() + chunk.len() > max_content_length {
                return Err(WebFetchError::ResponseTooLarge {
                    max: max_content_length,
                });
            }
            body.extend_from_slice(&chunk);
        }

        return Ok(FetchResult::Content {
            body,
            content_type,
            final_url,
            status_code,
            retry_after,
        });
    }
}

fn is_same_host(a: &Url, b: &Url) -> bool {
    a.host_str() == b.host_str()
}

/// 结果给谁：决定正文太长、或者根本不是文字时怎么办。
#[derive(Debug, Clone, Copy)]
pub enum Reader<'a> {
    /// 模型：长网页只给开头，全文存成文件，之后按行号接着读。`call_id` 用来起文件名。
    Model { call_id: &'a str },
    /// 插件脚本：它要的是能解析的整份正文，超过上限才截。
    Script,
}

/// 取回来的东西。
#[derive(Debug)]
pub enum Fetched {
    /// 没有正文，这句话就是结果（域名不在名单里、要换个地址再取）。
    Note(String),
    Page {
        status: u16,
        url: String,
        /// 对方要求等多久再来。
        wait: Option<Duration>,
        body: Body,
    },
}

impl Fetched {
    /// 写成工具结果：第一行 `HTTP <状态码> <最终地址>`，空一行，再是正文。
    pub async fn render(self, reader: Reader<'_>, params: &WebFetchParams) -> String {
        let (status, url, wait, body) = match self {
            Self::Note(note) => return note,
            Self::Page {
                status,
                url,
                wait,
                body,
            } => (status, url, wait, body),
        };
        let shown = match (body, reader) {
            (Body::Text { text, .. }, Reader::Script) => cut(text, params.max_script_length()),
            (Body::Text { text, ext }, Reader::Model { call_id }) => {
                long_page(text, ext, call_id, params.max_markdown_length()).await
            }
            (
                Body::File {
                    bytes,
                    what,
                    ext,
                    readable,
                },
                reader,
            ) => {
                let name = match reader {
                    Reader::Model { call_id } => call_id,
                    Reader::Script => "script",
                };
                saved_file(&bytes, &what, &ext, readable, name).await
            }
        };
        let wait = wait.map_or_else(String::new, |wait| {
            format!(
                "(The site asks to wait {} s before trying again.)\n\n",
                wait.as_secs()
            )
        });
        format!("HTTP {status} {url}\n\n{wait}{shown}")
    }
}

/// 超过 `max` 字节就截，截在字的边界上。
fn cut(mut text: String, max: usize) -> String {
    if text.len() > max {
        text.truncate(text.floor_char_boundary(max));
        text.push_str("\n\n[truncated]");
    }
    text
}

/// 一行超过它，按行读、按行搜都没用（压成一行的 JSON）：换个法子查。
const LONG_LINE: usize = 10_000;

/// 放得下就整份给；放不下给开头，全文存盘，告诉模型从第几行接着读。
async fn long_page(text: String, ext: &str, call_id: &str, max: usize) -> String {
    if text.len() <= max {
        return text;
    }
    let Some(path) = tool_output::save(call_id, ext, text.as_bytes()).await else {
        return format!(
            "{}\n\n[page truncated: {} bytes in full; the rest could not be saved.]",
            tool_output::head_at_line(&text, max),
            text.len()
        );
    };
    let head = tool_output::head_at_line(&text, max);
    let next = head.matches('\n').count() + 1;
    let how = if text.lines().any(|line| line.len() > LONG_LINE) {
        "It has very long lines, so read_file and grep would return too much: \
         query it with bash instead (for example jq or python3)."
            .to_string()
    } else {
        // 停在行尾才能说上面的不用重读；停在行中间（只会是第一行）得从那一行重来。
        let from = if head.ends_with('\n') {
            format!("offset={next}; do not re-read the lines above")
        } else {
            format!("offset={next} (the part above stops inside line {next}, so start there again)")
        };
        format!(
            "Read the rest with read_file {from}. \
             To find something specific, grep that file instead."
        )
    };
    format!(
        "{head}\n\n[page truncated: showing the first {} of {} bytes ({} lines in full). \
         Full page written to: {path}. {how}]",
        head.len(),
        text.len(),
        tool_output::line_count(text.as_bytes()),
    )
}

async fn saved_file(bytes: &[u8], what: &str, ext: &str, readable: bool, call_id: &str) -> String {
    let what = format!("{what}, {}", size(bytes.len()));
    // 脚本的调用没有自己的编号，一次一个名字，免得后一个盖掉前一个。
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nth = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(path) = tool_output::save(&format!("{call_id}-{nth}"), ext, bytes).await else {
        return format!("[{what}. It could not be saved.]");
    };
    let how = if readable {
        "Open it with read_file."
    } else {
        "read_file cannot open this type; use bash if you need what is inside."
    };
    format!("[{what}. Saved to: {path}. {how}]")
}

fn size(bytes: usize) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub async fn fetch_url(raw: &str, params: &WebFetchParams) -> Result<Fetched, WebFetchError> {
    let mut url = validate_url(raw)?;
    upgrade_to_https(&mut url);

    if let Some(list) = params.allowed_domains() {
        if let Some(blocked) = DomainMatcher::new(&list).check(&url) {
            let super::domain::DomainNotAllowed::DomainNotAllowed(host) = blocked;
            return Ok(Fetched::Note(format!(
                "Error: domain {host} is not in the allowed domains list"
            )));
        }
    }

    let http = HttpClient::new(params)?;
    let client = http.get_or_rebuild()?;
    let result = match fetch_hops(
        &client,
        &url,
        params.max_content_length(),
        params.allow_local(),
        params.via_proxy(),
    )
    .await
    {
        Ok(result) => result,
        Err(e @ WebFetchError::HttpRequest(_)) => {
            http.invalidate();
            return Err(e);
        }
        Err(e) => return Err(e),
    };
    Ok(match result {
        FetchResult::CrossHostRedirect {
            original_host,
            redirect_url,
        } => Fetched::Note(format!(
            "Error: cross-host redirect from {original_host} to {redirect_url}. Make a new web_fetch call with the redirect URL if needed."
        )),
        FetchResult::Content {
            body,
            content_type,
            final_url,
            status_code,
            retry_after,
        } => {
            let at = Url::parse(&final_url).unwrap_or(url);
            Fetched::Page {
                status: status_code,
                url: final_url,
                wait: retry_after,
                body: Body::of(body, &content_type, &at),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_url_accepts_valid() {
        assert!(validate_url("https://docs.python.org/3/").is_ok());
    }

    #[test]
    fn validate_url_rejects_single_label_hosts() {
        assert!(matches!(
            validate_url("https://intranet/"),
            Err(WebFetchError::SingleLabelHost { .. })
        ));
    }

    #[test]
    fn upgrade_to_https_skips_explicit_local_hosts() {
        let mut url = Url::parse("http://127.0.0.1:8080/").unwrap();
        upgrade_to_https(&mut url);
        assert_eq!(url.scheme(), "http");
        let mut remote = Url::parse("http://example.com/").unwrap();
        upgrade_to_https(&mut remote);
        assert_eq!(remote.scheme(), "https");
    }

    #[test]
    fn validate_url_rejects_credentials() {
        assert!(matches!(
            validate_url("https://user:pass@example.com/"),
            Err(WebFetchError::CredentialsInUrl)
        ));
    }

    fn page(text: &str, ext: &'static str) -> Fetched {
        Fetched::Page {
            status: 200,
            url: "https://example.com/".into(),
            wait: None,
            body: Body::Text {
                text: text.into(),
                ext,
            },
        }
    }

    fn at_most(max: usize) -> WebFetchParams {
        WebFetchParams {
            max_markdown_length: Some(max),
            ..local()
        }
    }

    const MODEL: Reader<'static> = Reader::Model { call_id: "call-7" };

    /// 提示里写的那个路径。
    fn path_in(out: &str, key: &str) -> std::path::PathBuf {
        let rest = out
            .split_once(key)
            .unwrap_or_else(|| panic!("没有路径：{out}"))
            .1;
        rest.split(". ").next().unwrap().trim().into()
    }

    /// 回归：上限落在一个汉字中间时，以前 `String::truncate` 直接 panic。
    #[tokio::test]
    async fn truncation_never_splits_a_character() {
        for max in 6..=9 {
            let out = page("网页正文很长", "md")
                .render(Reader::Script, &at_most(max))
                .await;
            let kept = if max < 9 { "网页" } else { "网页正" };
            assert_eq!(
                out,
                format!("HTTP 200 https://example.com/\n\n{kept}\n\n[truncated]"),
                "{max}"
            );
        }
    }

    /// 长网页：开头进对话，全文存盘，行号接得上；放得下的原样给、不落盘。
    #[tokio::test]
    async fn long_pages_keep_the_head_and_save_the_rest() {
        let _env = dock_base::test_env::scoped().home();
        let text: String = (1..=100).map(|n| format!("第 {n} 行\n")).collect();
        let whole = page(&text, "md").render(MODEL, &at_most(text.len())).await;
        assert_eq!(whole, format!("HTTP 200 https://example.com/\n\n{text}"));
        assert!(!tool_output::spill_dir().exists(), "放得下就不落盘");

        let out = page(&text, "md").render(MODEL, &at_most(200)).await;
        let shown = out.lines().filter(|l| l.starts_with("第 ")).count();
        assert!((10..100).contains(&shown), "{out}");
        assert!(out.contains(&format!("offset={}", shown + 1)), "{out}");
        assert!(out.contains("(100 lines in full)"), "{out}");
        let path = path_in(&out, "Full page written to: ");
        assert_eq!(path.extension().unwrap(), "md");
        assert_eq!(std::fs::read_to_string(path).unwrap(), text);

        // 开头停在第一行中间（上限配得很小）：不能说「上面的别重读」，那一行还没给完。
        let text = format!("{}\n第二行\n", "字".repeat(300));
        let out = page(&text, "md").render(MODEL, &at_most(200)).await;
        assert!(
            out.contains("stops inside line 1") && out.contains("offset=1 "),
            "{out}"
        );
        assert!(!out.contains("do not re-read"), "{out}");

        // 压成一行的 JSON：按行读等于整份再来一遍，指它去用 bash。
        let json = format!("[{}0]", "1,".repeat(LONG_LINE));
        let out = page(&json, "json").render(MODEL, &at_most(200)).await;
        assert!(out.contains("jq") && !out.contains("offset="), "{out}");
    }

    /// 插件脚本要整份正文去解析：给模型的那个缺省上限管不着它。
    #[tokio::test]
    async fn scripts_get_the_whole_body() {
        let text = "x".repeat(60_000);
        let out = page(&text, "json").render(Reader::Script, &local()).await;
        assert!(out.ends_with(&text));
    }

    /// PDF、图片存成文件，内容不进对话。
    #[tokio::test]
    async fn files_are_saved_not_dumped() {
        let _env = dock_base::test_env::scoped().home();
        let server = crate::test_server::serve(vec![(
            200,
            "content-type: application/octet-stream\r\n",
            "%PDF-1.7 body",
        )])
        .await;
        let mut paths = Vec::new();
        for _ in 0..2 {
            let out = fetch_url(&server.url("/paper"), &local())
                .await
                .unwrap()
                .render(MODEL, &local())
                .await;
            assert!(
                out.contains("PDF document, 1 KB") && out.contains("read_file"),
                "{out}"
            );
            assert!(!out.contains("%PDF"), "{out}");
            paths.push(path_in(&out, "Saved to: "));
        }
        assert_ne!(paths[0], paths[1], "后一个不能盖掉前一个");
        assert_eq!(std::fs::read(&paths[0]).unwrap(), b"%PDF-1.7 body");
        assert_eq!(paths[0].extension().unwrap(), "pdf");
    }

    /// 太大的边下边停。
    #[tokio::test]
    async fn oversized_downloads_are_refused() {
        let server = crate::test_server::serve(vec![(200, "", "0123456789")]).await;
        let params = WebFetchParams {
            max_content_length: Some(5),
            ..local()
        };
        let e = fetch_url(&server.url("/"), &params).await.unwrap_err();
        assert!(
            matches!(e, WebFetchError::ResponseTooLarge { max: 5 }),
            "{e}"
        );
    }

    fn local() -> WebFetchParams {
        WebFetchParams {
            allow_local: Some(true),
            ..Default::default()
        }
    }

    /// 429 带短的 `Retry-After`：等一次再取，拿到正文。
    #[tokio::test]
    async fn short_retry_after_is_honoured_once() {
        let server = crate::test_server::serve(vec![
            (429, "retry-after: 1\r\n", "slow down"),
            (200, "content-type: text/plain\r\n", "正文"),
        ])
        .await;
        let started = std::time::Instant::now();
        let out = fetch_url(&server.url("/page"), &local())
            .await
            .unwrap()
            .render(MODEL, &local())
            .await;
        assert!(started.elapsed() >= Duration::from_secs(1), "没有等够");
        assert!(
            out.starts_with("HTTP 200 ") && out.ends_with("正文"),
            "{out}"
        );
        assert_eq!(server.requests().len(), 2);
    }

    /// 要等很久、或者等过一次还不行：不再请求，把状态和要等多久告诉模型。
    #[tokio::test]
    async fn long_retry_after_goes_back_to_the_model() {
        let server = crate::test_server::serve(vec![(429, "retry-after: 120\r\n", "busy")]).await;
        let out = fetch_url(&server.url("/"), &local())
            .await
            .unwrap()
            .render(MODEL, &local())
            .await;
        assert!(out.starts_with("HTTP 429 "), "{out}");
        assert!(out.contains("wait 120 s"), "{out}");
        assert_eq!(server.requests().len(), 1);

        let server = crate::test_server::serve(vec![(503, "retry-after: 0\r\n", "busy")]).await;
        let out = fetch_url(&server.url("/"), &local())
            .await
            .unwrap()
            .render(MODEL, &local())
            .await;
        assert!(out.starts_with("HTTP 503 "), "{out}");
        assert_eq!(server.requests().len(), 2);
    }
}
