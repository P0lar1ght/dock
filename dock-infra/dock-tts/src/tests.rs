use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::*;

struct Fake {
    base: String,
    hits: Arc<AtomicUsize>,
    /// 同时在处理的最多几个。
    peak: Arc<AtomicUsize>,
    last: Arc<std::sync::Mutex<String>>,
}

async fn fake(status: &'static str, body: Vec<u8>) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let (hits, peak, busy) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let last = Arc::new(std::sync::Mutex::new(String::new()));
    let (h, p, l) = (hits.clone(), peak.clone(), last.clone());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (h, p, l, busy, body) =
                (h.clone(), p.clone(), l.clone(), busy.clone(), body.clone());
            tokio::spawn(async move {
                let mut got = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).await.unwrap();
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    if n == 0 || text.trim_end().ends_with('}') {
                        *l.lock().unwrap() = text;
                        break;
                    }
                }
                h.fetch_add(1, Ordering::SeqCst);
                p.fetch_max(busy.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(30)).await;
                busy.fetch_sub(1, Ordering::SeqCst);
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                s.write_all(head.as_bytes()).await.unwrap();
                s.write_all(&body).await.unwrap();
            });
        }
    });
    Fake {
        base,
        hits,
        peak,
        last,
    }
}

fn config(base: &str) -> TtsConfig {
    TtsConfig {
        api_base_url: base.into(),
        model: "m".into(),
        voice: "me".into(),
        api_key: Some("sk-1".into()),
        timeout_secs: 5,
    }
}

#[tokio::test]
async fn speaks_once_then_serves_from_cache() {
    let f = fake("200 OK", wav::sample(1200, Some(u32::MAX))).await;
    let dir = tempfile::tempdir().unwrap();
    let c = config(&f.base);
    let first = Tts::new(dir.path()).speak(&c, " 你好 ").await.unwrap();
    assert!(!first.cached && (first.seconds - 1.2).abs() < 1e-9);
    let sent = f.last.lock().unwrap().clone();
    assert!(sent.starts_with("POST /v1/audio/speech "));
    assert!(sent.to_lowercase().contains("authorization: bearer sk-1"));
    assert!(sent.contains("\"input\":\"你好\"") && sent.contains("\"response_format\":\"wav\""));
    // 换一个进程（新的 Tts）也认得
    let again = Tts::new(dir.path()).speak(&c, "你好").await.unwrap();
    assert!(again.cached && again.wav == first.wav);
    assert_eq!(f.hits.load(Ordering::SeqCst), 1);
    // 换了音色不是同一句
    let other = TtsConfig {
        voice: "other".into(),
        ..c
    };
    assert!(
        !Tts::new(dir.path())
            .speak(&other, "你好")
            .await
            .unwrap()
            .cached
    );
}

#[tokio::test]
async fn one_at_a_time_and_the_same_line_is_not_made_twice() {
    let f = fake("200 OK", wav::sample(100, None)).await;
    let dir = tempfile::tempdir().unwrap();
    let (tts, c) = (Tts::new(dir.path()), config(&f.base));
    let (a, b, d) = tokio::join!(
        tts.speak(&c, "一"),
        tts.speak(&c, "一"),
        tts.speak(&c, "二")
    );
    assert!(a.is_ok() && b.is_ok() && d.is_ok());
    assert_eq!(f.hits.load(Ordering::SeqCst), 2);
    assert_eq!(f.peak.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failures_say_what_happened_and_are_not_cached() {
    let dir = tempfile::tempdir().unwrap();
    let tts = Tts::new(dir.path());
    let f = fake("500 Oops", b"model missing".to_vec()).await;
    let e = tts.speak(&config(&f.base), "你好").await.unwrap_err();
    assert!(e.contains("500") && e.contains("model missing"), "{e}");
    let f = fake("200 OK", b"ID3 mp3".to_vec()).await;
    assert!(tts
        .speak(&config(&f.base), "你好")
        .await
        .unwrap_err()
        .contains("WAV"));
    let e = tts
        .speak(&config("http://127.0.0.1:1/v1"), "你好")
        .await
        .unwrap_err();
    assert!(e.contains("连不上"), "{e}");
    assert!(tts.speak(&config(&f.base), "  ").await.is_err());
    assert!(tts
        .speak(&config(&f.base), &"字".repeat(MAX_CHARS + 1))
        .await
        .is_err());
    assert!(!dir.path().join("cache").exists());
}

/// 连着念几句共用一条连接：以前每句都新建客户端，https 服务每句都重新握手、重建证书校验器。
#[tokio::test]
async fn lines_share_one_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let conns = Arc::new(AtomicUsize::new(0));
    let seen = conns.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let wav = wav::sample(100, None);
                let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n", wav.len());
                while read_request(&mut s).await.is_some() {
                    s.write_all(head.as_bytes()).await.unwrap();
                    s.write_all(&wav).await.unwrap();
                }
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let (tts, c) = (Tts::new(dir.path()), config(&base));
    for line in ["一", "二", "三"] {
        tts.speak(&c, line).await.unwrap();
    }
    assert_eq!(conns.load(Ordering::SeqCst), 1);
}

/// 读一个请求，对方断开就是 `None`。
async fn read_request(s: &mut (impl tokio::io::AsyncRead + Unpin)) -> Option<String> {
    let (mut got, mut buf) = (Vec::new(), [0u8; 4096]);
    loop {
        let n = s.read(&mut buf).await.ok().filter(|n| *n > 0)?;
        got.extend_from_slice(&buf[..n]);
        if got.ends_with(b"}") {
            return Some(String::from_utf8_lossy(&got).into());
        }
    }
}

/// 服务器让客户端跳到同一主机、同一端口的 http：reqwest 这时不去掉 `Authorization`，
/// 跟过去密钥就明文发出去了。
#[tokio::test]
async fn a_key_never_follows_a_redirect_down_to_http() {
    let cert = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
        )
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.cert.der().clone()).unwrap();
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();

    // 同一个端口：TLS 握手开头是 0x16，别的当明文。
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let plain = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let leaked = plain.clone();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let mut first = [0u8; 1];
            tcp.peek(&mut first).await.unwrap();
            if first[0] == 0x16 {
                let mut s = acceptor.accept(tcp).await.unwrap();
                read_request(&mut s).await;
                let to = format!("http://localhost:{port}/v1/audio/speech");
                let resp = format!("HTTP/1.1 307 Temporary Redirect\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n");
                s.write_all(resp.as_bytes()).await.unwrap();
                s.flush().await.unwrap();
            } else if let Some(request) = read_request(&mut tcp).await {
                leaked.lock().unwrap().push(request);
            }
        }
    });

    let c = config(&format!("https://localhost:{port}/v1"));
    let url = format!("{}/audio/speech", c.api_base_url).parse().unwrap();
    let client = build_client(true, Some(tls)).unwrap();
    let err = post(&client, url, &c, "机密").await.unwrap_err();
    assert!(plain.lock().unwrap().is_empty(), "{plain:?}");
    assert!(err.contains("https 跳到 http"), "{err}");
}
