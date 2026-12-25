//! 出站 TLS：真的握手，对着本地只开 TLS 1.3 的服务器。

use std::error::Error;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use dock_base::{http, tls};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

/// 起一个只开 TLS 1.3 的 https 服务器，每个请求都回 `response`。返回（端口，它的根证书）。
async fn tls13_server(response: String) -> (u16, CertificateDer<'static>) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "Dock TLS Test CA");
    let ca = ca_params.self_signed(&ca_key).unwrap().der().clone();
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".to_string()])
        .unwrap()
        .signed_by(&key, &Issuer::new(ca_params, ca_key))
        .unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
    )
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            if let Ok(mut s) = acceptor.accept(tcp).await {
                let _ = s.read(&mut [0u8; 4096]).await;
                let _ = s.write_all(response.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });
    (port, ca)
}

fn ok(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

/// 和 `client_builder` 同一条路，多信一张测试用的根证书。
fn client_trusting(ca: CertificateDer<'static>) -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .use_preconfigured_tls(tls::client_config_with_roots([ca]).unwrap())
        .redirect(http::redirects(5))
        .build()
        .unwrap()
}

fn chain(e: &dyn Error) -> String {
    let mut out = e.to_string();
    let mut next = e.source();
    while let Some(e) = next {
        out.push_str(&format!(" / {e}"));
        next = e.source();
    }
    out
}

/// 回归：以前 macOS 上走 SecureTransport，最高 TLS 1.2，只开 1.3 的 MCP 服务器握手就失败
/// （`bad protocol version`）。
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_only_speaks_tls13_is_reachable() {
    let (port, ca) = tls13_server(ok("hi")).await;
    let resp = client_trusting(ca)
        .get(format!("https://localhost:{port}/"))
        .send()
        .await
        .unwrap_or_else(|e| panic!("{}", chain(&e)));
    assert_eq!(resp.text().await.unwrap(), "hi");
}

/// 默认的客户端：版本谈得拢，但证书不在系统信任里就得拒绝——报的是证书，不是协议版本。
#[tokio::test(flavor = "multi_thread")]
async fn the_default_client_still_rejects_untrusted_certificates() {
    let (port, _) = tls13_server(ok("hi")).await;
    let err = http::client_builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("https://localhost:{port}/"))
        .send()
        .await
        .unwrap_err();
    let err = chain(&err);
    assert!(err.contains("certificate"), "{err}");
    assert!(!err.contains("protocol version"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_from_https_to_http_is_refused() {
    let plain = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = plain.local_addr().unwrap();
    let hits = Arc::new(AtomicUsize::new(0));
    let seen = hits.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = plain.accept().await {
            seen.fetch_add(1, Ordering::SeqCst);
            let _ = s.read(&mut [0u8; 4096]).await;
            let _ = s.write_all(ok("plain").as_bytes()).await;
        }
    });
    let (port, ca) = tls13_server(format!(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ))
    .await;
    let client = client_trusting(ca);
    let err = client
        .post(format!("https://localhost:{port}/"))
        .body("secret")
        .send()
        .await
        .unwrap_err();
    assert!(err.is_redirect(), "{}", chain(&err));
    assert_eq!(hits.load(Ordering::SeqCst), 0, "正文不能明文发出去");

    // 本来就是明文的不受影响。
    let resp = client.get(format!("http://{target}/")).send().await;
    assert_eq!(resp.unwrap().text().await.unwrap(), "plain");
}
