//! 网关层退避、Jitter 与可取消睡眠策略。
//!
//! 结合 Codex（`0.9..1.1` Jitter）与 Grok-build（指数退避上限 30s + `Retry-After` 优先 +
//! 零新依赖的哈希抖动），防止多实例同时撞向同一上游引发重试风暴。

use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

pub const DEFAULT_BASE_DELAY_MS: u64 = 800;
pub const MAX_RETRY_BACKOFF: Duration = Duration::from_secs(30);
pub const HTTP1_REBUILD_BACKOFF: Duration = Duration::from_millis(250);
/// 网关层最多替上游的 `Retry-After` 干等多久。再长（额度几小时后才重置这种）就不在请求里
/// 睡着，报出去交给账号轮换 / 备用模型，或者让人看见要等多久。
pub const MAX_HONORED_RETRY_AFTER: Duration = Duration::from_secs(300);

fn jitter_hash_offset(span_inclusive: u64) -> u64 {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if span_inclusive == 0 {
        return 0;
    }
    // `RandomState` 每个进程随机取键（`DefaultHasher::new()` 是固定键）：几个 Dock 同时撞上
    // 同一个限流时各自错开，而不是按同一串序号算出一模一样的等待。
    static KEYS: std::sync::OnceLock<std::collections::hash_map::RandomState> =
        std::sync::OnceLock::new();
    let mut hasher = KEYS.get_or_init(Default::default).build_hasher();
    SEQ.fetch_add(1, Ordering::Relaxed).hash(&mut hasher);
    std::thread::current().id().hash(&mut hasher);
    hasher.finish() % (span_inclusive.saturating_add(1))
}

/// 在基础时长上叠加 ±20% 对称抖动（零第三方随机库依赖）。
pub fn jitter_backoff(base: Duration) -> Duration {
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    if base_ms <= 5 {
        return base;
    }
    let range = base_ms / 5;
    let offset = jitter_hash_offset(range.saturating_mul(2));
    Duration::from_millis(base_ms - range + offset)
}

/// 在基础时长上仅叠加轻微正向抖动（0..+10%），绝不早于上游要求的等待时间。
pub fn positive_jitter(base: Duration) -> Duration {
    let base_ms = u64::try_from(base.as_millis()).unwrap_or(u64::MAX);
    if base_ms <= 5 {
        return base;
    }
    let range = base_ms / 10;
    let offset = jitter_hash_offset(range);
    base.saturating_add(Duration::from_millis(offset))
}

/// 第 `attempt` 次重试（从 1 开始）的指数退避时长（上限 [`MAX_RETRY_BACKOFF`]）。
pub fn exponential_backoff(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(10);
    let raw_ms = DEFAULT_BASE_DELAY_MS
        .saturating_mul(1u64 << shift)
        .min(MAX_RETRY_BACKOFF.as_millis() as u64);
    jitter_backoff(Duration::from_millis(raw_ms))
}

/// 优先采纳上游提供的 `Retry-After`（不截断并叠加 0..+10% 轻微正向抖动），否则走指数退避（上限 [`MAX_RETRY_BACKOFF`]）。
pub fn retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    match retry_after.filter(|d| !d.is_zero()) {
        Some(dur) => positive_jitter(dur),
        None => exponential_backoff(attempt),
    }
}

/// 可随时被 `CancellationToken` 中断的睡眠。取消时返回 `false`。
pub async fn sleep_or_cancel(delay: Duration, cancel: Option<&CancellationToken>) -> bool {
    if delay.is_zero() {
        return !cancel.is_some_and(CancellationToken::is_cancelled);
    }
    match cancel {
        Some(token) => {
            tokio::select! {
                biased;
                _ = token.cancelled() => false,
                _ = tokio::time::sleep(delay) => true,
            }
        }
        None => {
            tokio::time::sleep(delay).await;
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exponential_backoff_grows_and_caps_at_max() {
        let d1 = exponential_backoff(1);
        let d2 = exponential_backoff(2);
        let d3 = exponential_backoff(3);
        let d10 = exponential_backoff(10);
        assert!(d1 >= Duration::from_millis(640) && d1 <= Duration::from_millis(960));
        assert!(d2 >= Duration::from_millis(1280) && d2 <= Duration::from_millis(1920));
        assert!(d3 >= Duration::from_millis(2560) && d3 <= Duration::from_millis(3840));
        // 上限 30s ± 20% = 24s..36s
        assert!(d10 >= Duration::from_secs(24) && d10 <= Duration::from_secs(36));
    }

    #[test]
    fn retry_delay_prefers_bounded_retry_after() {
        let d = retry_delay(1, Some(Duration::from_secs(5)));
        assert!(d >= Duration::from_secs(5) && d <= Duration::from_millis(5500));
        let long = retry_delay(1, Some(Duration::from_secs(120)));
        assert!(long >= Duration::from_secs(120) && long <= Duration::from_secs(132));
    }

    #[test]
    fn retry_delay_never_retries_earlier_than_retry_after() {
        let sub_ms = Duration::from_millis(5000) + Duration::from_micros(500);
        for _ in 0..32 {
            let d = retry_delay(1, Some(Duration::from_secs(5)));
            assert!(
                d >= Duration::from_secs(5) && d <= Duration::from_millis(5500),
                "Retry-After 不应提前重试：got {d:?}"
            );
            let sub = retry_delay(1, Some(sub_ms));
            assert!(
                sub >= sub_ms,
                "含亚毫秒的 Retry-After 也不应提前重试：got {sub:?}"
            );
            let long = retry_delay(1, Some(Duration::from_secs(120)));
            assert!(
                long >= Duration::from_secs(120) && long <= Duration::from_secs(132),
                "长 Retry-After 不应被截断后提前重试：got {long:?}"
            );
        }
    }
}
