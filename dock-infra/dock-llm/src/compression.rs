//! 大请求体 HTTP `gzip` 压缩（借鉴 Grok-build `request_compression.rs` 阈值与卸载策略）。
//!
//! 仅在 `[model.<id>]` / `[provider.<id>]` 或环境变量开启 `request_compression = "gzip"`
//! 且序列化后的 JSON 体积 >= 64KB 时启用；>= 1MB 卸载到 `tokio::task::spawn_blocking`
//! 以避免阻塞异步运行时。压缩出错时 fail-open 回落明文 JSON。

use std::io::Write;

use dock_base::config::RequestCompression;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde_json::Value;

/// 小于此阈值时不值得花 CPU 压缩。
pub(crate) const MIN_COMPRESS_BYTES: usize = 64 * 1024;
/// 超过此阈值时卸载到 blocking 线程池压缩，避免阻塞 Tokio worker。
pub(crate) const OFFLOAD_COMPRESS_BYTES: usize = 1024 * 1024;

pub(crate) struct PreparedBody {
    pub bytes: Vec<u8>,
    pub compressed: bool,
}

pub(crate) async fn prepare_body(mode: RequestCompression, body: &Value) -> PreparedBody {
    let raw = serde_json::to_vec(body).unwrap_or_default();
    if mode != RequestCompression::Gzip || raw.len() < MIN_COMPRESS_BYTES {
        return PreparedBody {
            bytes: raw,
            compressed: false,
        };
    }
    let compressed = if raw.len() >= OFFLOAD_COMPRESS_BYTES {
        let owned = raw.clone();
        match tokio::task::spawn_blocking(move || gzip_compress(&owned)).await {
            Ok(res) => res,
            Err(join_err) => Err(std::io::Error::other(join_err)),
        }
    } else {
        gzip_compress(&raw)
    };
    match compressed {
        Ok(bytes) if bytes.len() < raw.len() => PreparedBody {
            bytes,
            compressed: true,
        },
        Ok(_) => PreparedBody {
            bytes: raw,
            compressed: false,
        },
        Err(error) => {
            tracing::warn!(%error, "gzip 请求体压缩失败，回落明文 JSON");
            PreparedBody {
                bytes: raw,
                compressed: false,
            }
        }
    }
}

fn gzip_compress(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    let started = std::time::Instant::now();
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(raw)?;
    let out = encoder.finish()?;
    tracing::debug!(
        pre_bytes = raw.len(),
        post_bytes = out.len(),
        duration_ms = started.elapsed().as_millis() as u64,
        "gzip 压缩大请求体"
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::read::GzDecoder;
    use serde_json::json;
    use std::io::Read;

    #[tokio::test]
    async fn skips_small_bodies_and_compresses_large_json() {
        let small = json!({"model": "m", "input": "hello"});
        let p_small = prepare_body(RequestCompression::Gzip, &small).await;
        assert!(!p_small.compressed);

        let large = json!({"model": "m", "input": "abc123 ".repeat(12_000)});
        let p_none = prepare_body(RequestCompression::None, &large).await;
        assert!(!p_none.compressed);

        let p_gzip = prepare_body(RequestCompression::Gzip, &large).await;
        assert!(p_gzip.compressed);
        assert!(p_gzip.bytes.len() < p_none.bytes.len());

        let mut dec = GzDecoder::new(&p_gzip.bytes[..]);
        let mut restored = Vec::new();
        dec.read_to_end(&mut restored).unwrap();
        assert_eq!(restored, p_none.bytes);
    }
}
