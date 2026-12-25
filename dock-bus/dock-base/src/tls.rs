//! 出站 TLS 的统一起点：rustls（TLS 1.2 / 1.3），证书交给操作系统判断。
//!
//! 不用 native-tls：它在 macOS 上是 SecureTransport，最高只到 TLS 1.2——只开 1.3 的服务器
//! 握手就失败（`-9836 bad protocol version`），反过来却还接受 TLS 1.0 / 1.1 和没有前向保密的
//! 套件。在 Linux 上它又让产物动态链 OpenSSL。
//!
//! 证书用 `rustls-platform-verifier`：macOS 走 Security.framework，钥匙串里信任的企业 / 自签 CA
//! 照样认；Linux 读系统证书目录（认 `SSL_CERT_FILE` / `SSL_CERT_DIR`）。

use std::sync::{Arc, LazyLock};

use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, ConfigBuilder, RootCertStore, WantsVerifier};
use rustls_platform_verifier::Verifier;

/// Dock 对外只讲 HTTP/1.1（WebSocket 握手也是它）。
const ALPN: &[u8] = b"http/1.1";

/// 全进程共用的一份配置；克隆很便宜，TLS 会话缓存也跟着共用。
///
/// 系统里一张根证书都没有时（没装 `ca-certificates` 的 Linux 容器）记一条警告，给一份谁都不信的
/// 配置：明文的本机模型照常能连，https 一律验不过，不会悄悄放行。
pub fn client_config() -> ClientConfig {
    static CONFIG: LazyLock<ClientConfig> = LazyLock::new(|| {
        client_config_with_roots([]).unwrap_or_else(|e| {
            tracing::warn!(%e, "读不到系统根证书，https 连接都会失败；Linux 上装 ca-certificates");
            http1(
                builder(provider())
                    .with_root_certificates(RootCertStore::empty())
                    .with_no_client_auth(),
            )
        })
    });
    CONFIG.clone()
}

/// 同 [`client_config`]，在系统根证书之外再信 `extra`（DER）。
pub fn client_config_with_roots(
    extra: impl IntoIterator<Item = CertificateDer<'static>>,
) -> Result<ClientConfig, rustls::Error> {
    let provider = provider();
    let verifier = Verifier::new_with_extra_roots(extra, provider.clone())?;
    // `dangerous` 只是 rustls 给「自带校验器」起的名字：换上的是系统的证书判断，不是跳过校验。
    Ok(http1(
        builder(provider)
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth(),
    ))
}

/// 显式给 ring：不靠进程级默认 provider，谁先初始化都一样。
fn provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn builder(provider: Arc<CryptoProvider>) -> ConfigBuilder<ClientConfig, WantsVerifier> {
    ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("ring 支持 rustls 默认的协议版本")
}

fn http1(mut config: ClientConfig) -> ClientConfig {
    config.alpn_protocols = vec![ALPN.to_vec()];
    config
}
