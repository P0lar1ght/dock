//! 无凭证传输预热（借鉴 Grok-build `prewarm.rs`）：
//!
//! 用户开始打字、启动、切换模型时，对目标 `origin` 执行一次轻量连接预热，提前完成
//! DNS + TCP + TLS 握手并将连接留在共享 `reqwest::Client` 池中，降低首字延迟（TTFT）。

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use super::llm_client;

const PREWARM_TIMEOUT: Duration = Duration::from_secs(10);
/// 多久之内算还热着。比连接池的闲置上限（90 秒）短：打字打到一半、发出去之前连接刚好过期，
/// 等于没预热。
const WARM_WINDOW: Duration = Duration::from_secs(60);
/// 预热失败后歇多久再试：断网时打字不该每一下都去连一次。
const FAIL_COOLDOWN: Duration = Duration::from_secs(15);
const DRAIN_CAP_BYTES: usize = 64 * 1024;
const MAX_TRACKED_ORIGINS: usize = 32;

enum WarmState {
    InFlight,
    Warmed(Instant),
    Failed(Instant),
}

impl WarmState {
    /// 现在不用再去连：正在连、还热着、刚失败过。
    fn settled(&self, now: Instant) -> bool {
        match self {
            Self::InFlight => true,
            Self::Warmed(at) => now.duration_since(*at) < WARM_WINDOW,
            Self::Failed(at) => now.duration_since(*at) < FAIL_COOLDOWN,
        }
    }
}

static WARM_STATE: LazyLock<Mutex<HashMap<String, WarmState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PrewarmOutcome {
    NoOrigin,
    AlreadyClaimed,
    TrackerFull,
    Warmed,
    Failed,
    TimedOut,
}

struct OriginClaim {
    origin: String,
    committed: bool,
}

impl OriginClaim {
    fn commit(mut self) {
        let origin = std::mem::take(&mut self.origin);
        self.committed = true;
        WARM_STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(origin, WarmState::Warmed(Instant::now()));
    }
}

impl Drop for OriginClaim {
    fn drop(&mut self) {
        if !self.committed && !self.origin.is_empty() {
            WARM_STATE
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    std::mem::take(&mut self.origin),
                    WarmState::Failed(Instant::now()),
                );
        }
    }
}

pub(crate) fn endpoint_origin(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

fn claim_origin(origin: &str, now: Instant) -> Result<OriginClaim, PrewarmOutcome> {
    let mut state = WARM_STATE.lock().unwrap_or_else(PoisonError::into_inner);
    if state.get(origin).is_some_and(|s| s.settled(now)) {
        return Err(PrewarmOutcome::AlreadyClaimed);
    }
    if state.len() >= MAX_TRACKED_ORIGINS {
        state.retain(|_, s| s.settled(now));
        if state.len() >= MAX_TRACKED_ORIGINS {
            return Err(PrewarmOutcome::TrackerFull);
        }
    }
    state.insert(origin.to_string(), WarmState::InFlight);
    Ok(OriginClaim {
        origin: origin.to_string(),
        committed: false,
    })
}

/// 对 `base_url` 对应的 origin 做一次无凭证轻连接预热。
pub async fn prewarm_transport(base_url: &str) -> PrewarmOutcome {
    let Some(origin) = endpoint_origin(base_url) else {
        return PrewarmOutcome::NoOrigin;
    };
    let claim = match claim_origin(&origin, Instant::now()) {
        Ok(c) => c,
        Err(outcome) => return outcome,
    };
    let res = tokio::time::timeout(PREWARM_TIMEOUT, dial_and_drain(&origin)).await;
    match res {
        Ok(Ok(())) => {
            claim.commit();
            tracing::debug!(origin = origin.as_str(), "LLM 连接池预热完成");
            PrewarmOutcome::Warmed
        }
        Ok(Err(error)) => {
            drop(claim);
            tracing::debug!(origin = origin.as_str(), %error, "LLM 连接池预热失败（不影响正常采样）");
            PrewarmOutcome::Failed
        }
        Err(_) => {
            drop(claim);
            tracing::debug!(origin = origin.as_str(), "LLM 连接池预热超时");
            PrewarmOutcome::TimedOut
        }
    }
}

async fn dial_and_drain(origin: &str) -> reqwest::Result<()> {
    let mut response = llm_client().head(origin).send().await?;
    let mut drained = 0usize;
    while let Some(chunk) = response.chunk().await? {
        drained += chunk.len();
        if drained >= DRAIN_CAP_BYTES {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn prewarms_once_per_idle_window_and_skips_repeat() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                    .await;
            }
        });
        let url = format!("http://{addr}/v1");
        assert_eq!(prewarm_transport(&url).await, PrewarmOutcome::Warmed);
        assert_eq!(
            prewarm_transport(&url).await,
            PrewarmOutcome::AlreadyClaimed
        );
        server.abort();
    }

    /// 连不上的时候歇一会儿再试：打字每一下都会来问。
    #[tokio::test]
    async fn a_failed_prewarm_is_not_retried_right_away() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        drop(listener);
        assert_eq!(prewarm_transport(&url).await, PrewarmOutcome::Failed);
        assert_eq!(
            prewarm_transport(&url).await,
            PrewarmOutcome::AlreadyClaimed
        );
    }

    #[test]
    fn a_warm_connection_is_refreshed_before_the_pool_drops_it() {
        let at = Instant::now();
        let warmed = WarmState::Warmed(at);
        assert!(warmed.settled(at + Duration::from_secs(59)));
        assert!(!warmed.settled(at + Duration::from_secs(61)));
        let failed = WarmState::Failed(at);
        assert!(!failed.settled(at + Duration::from_secs(16)));
    }
}
