//! 按上游 endpoint origin 隔离的滑动窗口三态熔断器（Closed / Open / HalfOpen）。
//!
//! 借鉴 `grok-build` 的 `xai-circuit-breaker` 设计：
//! - 使用单调时钟基准偏移 + 原子镜像，无锁快速读；
//! - `HalfOpen` 探测槽位带有超时回收：如果持有探测权的请求因 Stop/cancel 被 drop
//!   而未调用 `record`，超过冷却窗口后下一个请求可回收槽位，防止永久卡死在半开态；
//! - 只对服务端/网络层故障（5xx、超时、传输错误）计数；4xx 参数错误或配额耗尽不熔断。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// 熔断器状态。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum BreakerState {
    Closed = 0,
    Open = 1,
    HalfOpen = 2,
}

impl BreakerState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Open,
            2 => Self::HalfOpen,
            _ => Self::Closed,
        }
    }
}

/// 熔断开启时拒绝请求返回的剩余冷却信息。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BreakerOpen {
    pub retry_after: Duration,
}

/// 熔断器阈值配置。
#[derive(Clone, Debug)]
pub struct BreakerConfig {
    pub enabled: bool,
    pub min_samples: usize,
    pub error_rate_threshold: f64,
    pub window_duration: Duration,
    pub open_duration: Duration,
    pub half_open_max_probes: usize,
}

impl Default for BreakerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_samples: 5,
            error_rate_threshold: 0.6,
            window_duration: Duration::from_secs(60),
            open_duration: Duration::from_secs(30),
            half_open_max_probes: 1,
        }
    }
}

#[derive(Default)]
struct SlidingWindow {
    samples: VecDeque<(Instant, bool)>,
    failures: usize,
}

impl SlidingWindow {
    fn push(&mut self, is_failure: bool, now: Instant) {
        self.samples.push_back((now, is_failure));
        if is_failure {
            self.failures += 1;
        }
    }

    fn evict(&mut self, window: Duration, now: Instant) {
        while let Some(&(ts, failed)) = self.samples.front() {
            if now.saturating_duration_since(ts) > window {
                self.samples.pop_front();
                if failed {
                    self.failures = self.failures.saturating_sub(1);
                }
            } else {
                break;
            }
        }
    }

    fn clear(&mut self) {
        self.samples.clear();
        self.failures = 0;
    }

    fn len(&self) -> usize {
        self.samples.len()
    }

    fn error_rate(&self) -> f64 {
        if self.samples.is_empty() {
            0.0
        } else {
            self.failures as f64 / self.samples.len() as f64
        }
    }
}

/// 线程安全、可廉价克隆的熔断器句柄。
#[derive(Clone)]
pub struct CircuitBreaker {
    inner: Arc<Inner>,
}

struct Inner {
    config: BreakerConfig,
    state: AtomicU8,
    baseline: Instant,
    opened_at_millis: AtomicU64,
    half_open_probes: AtomicUsize,
    probe_claimed_at_millis: AtomicU64,
    is_open_fast: AtomicBool,
    window: Mutex<SlidingWindow>,
}

impl CircuitBreaker {
    pub fn new(config: BreakerConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                state: AtomicU8::new(BreakerState::Closed as u8),
                baseline: Instant::now(),
                opened_at_millis: AtomicU64::new(0),
                half_open_probes: AtomicUsize::new(0),
                probe_claimed_at_millis: AtomicU64::new(0),
                is_open_fast: AtomicBool::new(false),
                window: Mutex::new(SlidingWindow::default()),
            }),
        }
    }

    pub fn state(&self) -> BreakerState {
        BreakerState::from_u8(self.inner.state.load(Ordering::Acquire))
    }

    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.inner.is_open_fast.load(Ordering::Relaxed)
    }

    fn elapsed_ms(&self, now: Instant) -> u64 {
        u64::try_from(
            now.saturating_duration_since(self.inner.baseline)
                .as_millis(),
        )
        .unwrap_or(u64::MAX)
    }

    /// 请求发送前检查：允许通过返回 `Ok(())`，熔断期满则自动转为 `HalfOpen` 放行探测，
    /// 否则返回 `Err(BreakerOpen)`。
    pub fn check(&self) -> Result<(), BreakerOpen> {
        self.check_at(Instant::now())
    }

    pub(crate) fn check_at(&self, now: Instant) -> Result<(), BreakerOpen> {
        if !self.inner.config.enabled {
            return Ok(());
        }
        match self.state() {
            BreakerState::Closed => Ok(()),
            BreakerState::Open => self.check_open(now),
            BreakerState::HalfOpen => self.try_half_open_probe(now),
        }
    }

    fn check_open(&self, now: Instant) -> Result<(), BreakerOpen> {
        let now_ms = self.elapsed_ms(now);
        let opened_ms = self.inner.opened_at_millis.load(Ordering::Acquire);
        let open_ms =
            u64::try_from(self.inner.config.open_duration.as_millis()).unwrap_or(u64::MAX);
        let elapsed = now_ms.saturating_sub(opened_ms);
        if elapsed < open_ms {
            return Err(BreakerOpen {
                retry_after: Duration::from_millis(open_ms.saturating_sub(elapsed)),
            });
        }
        if self
            .inner
            .state
            .compare_exchange(
                BreakerState::Open as u8,
                BreakerState::HalfOpen as u8,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            self.inner.is_open_fast.store(false, Ordering::Release);
            self.inner.half_open_probes.store(1, Ordering::Release);
            self.inner
                .probe_claimed_at_millis
                .store(now_ms, Ordering::Release);
            tracing::info!("LLM 端点熔断器进入 HalfOpen 探测态");
            return Ok(());
        }
        match self.state() {
            BreakerState::Closed => Ok(()),
            BreakerState::HalfOpen => self.try_half_open_probe(now),
            BreakerState::Open => Err(BreakerOpen {
                retry_after: self.inner.config.open_duration,
            }),
        }
    }

    fn try_half_open_probe(&self, now: Instant) -> Result<(), BreakerOpen> {
        let max_probes = self.inner.config.half_open_max_probes.max(1);
        let now_ms = self.elapsed_ms(now);
        loop {
            let current = self.inner.half_open_probes.load(Ordering::Acquire);
            if current < max_probes {
                if self
                    .inner
                    .half_open_probes
                    .compare_exchange(current, current + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    self.inner
                        .probe_claimed_at_millis
                        .store(now_ms, Ordering::Release);
                    return Ok(());
                }
                continue;
            }
            // 若前一个探测者被 cancel 丢弃未回调 record()，超时后允许回收槽位。
            let claimed_ms = self.inner.probe_claimed_at_millis.load(Ordering::Acquire);
            let open_ms =
                u64::try_from(self.inner.config.open_duration.as_millis()).unwrap_or(u64::MAX);
            if now_ms.saturating_sub(claimed_ms) >= open_ms
                && self
                    .inner
                    .probe_claimed_at_millis
                    .compare_exchange(claimed_ms, now_ms, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                return Ok(());
            }
            return Err(BreakerOpen {
                retry_after: Duration::from_millis(500),
            });
        }
    }

    /// 记录一次请求结果（`success = true` 或 `false`）。
    pub fn record(&self, success: bool) {
        self.record_at(success, Instant::now());
    }

    pub(crate) fn record_at(&self, success: bool, now: Instant) {
        if !self.inner.config.enabled {
            return;
        }
        let is_failure = !success;
        match self.state() {
            BreakerState::Closed => {
                let should_trip = {
                    let mut win = self.inner.window.lock().unwrap();
                    win.push(is_failure, now);
                    win.evict(self.inner.config.window_duration, now);
                    win.len() >= self.inner.config.min_samples
                        && win.error_rate() >= self.inner.config.error_rate_threshold
                };
                if should_trip {
                    self.trip(now);
                }
            }
            BreakerState::HalfOpen => {
                if is_failure {
                    self.trip(now);
                } else {
                    self.close();
                }
            }
            BreakerState::Open => {
                let mut win = self.inner.window.lock().unwrap();
                win.push(is_failure, now);
                win.evict(self.inner.config.window_duration, now);
            }
        }
    }

    fn trip(&self, now: Instant) {
        let now_ms = self.elapsed_ms(now);
        self.inner.opened_at_millis.store(now_ms, Ordering::Release);
        self.inner
            .state
            .store(BreakerState::Open as u8, Ordering::Release);
        self.inner.is_open_fast.store(true, Ordering::Release);
        self.inner.half_open_probes.store(0, Ordering::Release);
        tracing::warn!(
            open_secs = self.inner.config.open_duration.as_secs(),
            "LLM 端点错误率越过阈值，熔断器跳闸为 Open"
        );
    }

    fn close(&self) {
        {
            let mut win = self.inner.window.lock().unwrap();
            win.clear();
        }
        self.inner
            .state
            .store(BreakerState::Closed as u8, Ordering::Release);
        self.inner.is_open_fast.store(false, Ordering::Release);
        self.inner.half_open_probes.store(0, Ordering::Release);
        tracing::info!("LLM 端点半开探测成功，熔断器恢复 Closed");
    }
}

/// 按 endpoint origin（`scheme://host[:port]`）+ 模型托管全局熔断器实例。
pub(crate) fn breaker_for_endpoint(base_url: &str, model: &str) -> Option<CircuitBreaker> {
    let origin = format!("{}#{model}", endpoint_origin(base_url)?);
    static REGISTRY: OnceLock<Mutex<HashMap<String, CircuitBreaker>>> = OnceLock::new();
    let mut map = REGISTRY
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap();
    Some(
        map.entry(origin)
            .or_insert_with(|| CircuitBreaker::new(BreakerConfig::default()))
            .clone(),
    )
}

fn endpoint_origin(base_url: &str) -> Option<String> {
    let url = reqwest::Url::parse(base_url).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trips_after_min_samples_and_recovers_via_half_open() {
        let cb = CircuitBreaker::new(BreakerConfig {
            enabled: true,
            min_samples: 4,
            error_rate_threshold: 0.75,
            window_duration: Duration::from_secs(60),
            open_duration: Duration::from_secs(10),
            half_open_max_probes: 1,
        });
        let t0 = cb.inner.baseline;
        assert!(cb.check_at(t0).is_ok());

        // 3 次失败 + 1 次成功 = 75% 错误率，达到阈值跳闸
        cb.record_at(false, t0);
        cb.record_at(false, t0);
        cb.record_at(true, t0);
        assert_eq!(cb.state(), BreakerState::Closed);
        cb.record_at(false, t0);
        assert_eq!(cb.state(), BreakerState::Open);
        assert!(cb.is_open());

        // 冷却期内拒绝
        let err = cb.check_at(t0 + Duration::from_secs(5)).unwrap_err();
        assert_eq!(err.retry_after, Duration::from_secs(5));

        // 冷却期满放行一个 HalfOpen 探测，第二个同时被拒
        assert!(cb.check_at(t0 + Duration::from_secs(10)).is_ok());
        assert_eq!(cb.state(), BreakerState::HalfOpen);
        assert!(cb.check_at(t0 + Duration::from_secs(11)).is_err());

        // 探测失败重新跳闸
        cb.record_at(false, t0 + Duration::from_secs(11));
        assert_eq!(cb.state(), BreakerState::Open);

        // 再次冷却期满并探测成功 -> Closed
        assert!(cb.check_at(t0 + Duration::from_secs(22)).is_ok());
        cb.record_at(true, t0 + Duration::from_secs(22));
        assert_eq!(cb.state(), BreakerState::Closed);
        assert!(!cb.is_open());
    }

    #[test]
    fn reclaims_abandoned_half_open_probe_after_open_duration() {
        let cb = CircuitBreaker::new(BreakerConfig {
            enabled: true,
            min_samples: 2,
            error_rate_threshold: 1.0,
            window_duration: Duration::from_secs(60),
            open_duration: Duration::from_secs(10),
            half_open_max_probes: 1,
        });
        let t0 = cb.inner.baseline;
        cb.record_at(false, t0);
        cb.record_at(false, t0);
        assert_eq!(cb.state(), BreakerState::Open);

        // 认领探测权但假装任务被 cancel 丢失，始终没调 record()
        assert!(cb.check_at(t0 + Duration::from_secs(10)).is_ok());
        assert!(cb.check_at(t0 + Duration::from_secs(15)).is_err());

        // 超过一个 open_duration 后可以回收槽位
        assert!(cb.check_at(t0 + Duration::from_secs(20)).is_ok());
        cb.record_at(true, t0 + Duration::from_secs(20));
        assert_eq!(cb.state(), BreakerState::Closed);
    }

    #[test]
    fn endpoint_origin_separates_ports_for_test_isolation() {
        let a = endpoint_origin("http://127.0.0.1:41001/v1").unwrap();
        let b = endpoint_origin("http://127.0.0.1:41002/v1").unwrap();
        assert_ne!(a, b);
    }
}
