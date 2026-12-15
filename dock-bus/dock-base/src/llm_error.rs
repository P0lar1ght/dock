//! 跨厂商中立的 LLM 请求错误分类与限流 / 重试头解析。
//!
//! 把 HTTP 状态码、响应体、SSE 流错误信封与传输层错误归成有限几类语义化的
//! [`LlmFailureKind`]，供 `dock-llm` 网关重试器、`dock-spine` 的
//! `agent/request-error` 插件链与熔断器共用。

use std::time::Duration;

use reqwest::header::HeaderMap;

/// 跨厂商中立的 LLM 失败分类。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LlmFailureKind {
    /// 429 瞬时速率限流（RPM / TPM / concurrency），带上游建议等待时间。
    RateLimit { retry_after_ms: Option<u64> },
    /// 套餐额度 / 余额 / 账单配额耗尽（不可重试，可切换账号或备用模型）。
    QuotaExceeded,
    /// 上下文窗口溢出（不可原样重试，可由压缩插件清理历史后重发）。
    ContextWindowExceeded,
    /// 413 请求体过大或图片解码/尺寸拒收（可剥离图片降级重试）。
    PayloadTooLarge,
    /// 401 / 403 鉴权或权限失败。
    Auth,
    /// 400 参数或能力不支持（可按 `error.param` 剥离字段）。
    UnsupportedCapability,
    /// 500 / 502 / 503 / 504 / 529 上游过载或服务端故障（可退避重试）。
    ServerOverloaded,
    /// 408 请求超时、连接超时或 SSE 流空闲超时。
    Timeout,
    /// DNS / TCP / TLS / 连接重置 / 流中途断流等传输层故障。
    Transport,
    /// 200 正常收尾但既无正文、也无推理与工具调用（空回复）。
    EmptyResponse,
    /// 熔断器处于 Open 状态，直接快速失败。
    CircuitOpen,
    /// 其它 4xx 客户端请求错误（参数/模型名/路径错误，不可重试）。
    InvalidRequest,
}

impl LlmFailureKind {
    /// 是否属于 `dock-llm` 网关层可直接退避重试的瞬态错误（前提：尚未产出任何有效流内容）。
    pub fn is_retryable_by_gateway(self) -> bool {
        matches!(
            self,
            Self::RateLimit { .. }
                | Self::ServerOverloaded
                | Self::Timeout
                | Self::Transport
                | Self::EmptyResponse
        )
    }

    /// 是否计入上游端点熔断器的失败样本（4xx 客户端错误 / 配额耗尽不熔断整个端点）。
    pub fn counts_for_circuit_breaker(self) -> bool {
        matches!(
            self,
            Self::ServerOverloaded | Self::Timeout | Self::Transport
        )
    }

    /// 如果携带上游建议的等待时间，返回 `Duration`。
    pub fn retry_after(self) -> Option<Duration> {
        match self {
            Self::RateLimit {
                retry_after_ms: Some(ms),
            } if ms > 0 => Some(Duration::from_millis(ms)),
            _ => None,
        }
    }
}

/// 从响应头和响应体提取到的上游限流状态摘要（仅供日志 / 可观测性展示）。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RateLimitHint {
    pub remaining_requests: Option<u64>,
    pub remaining_tokens: Option<u64>,
    pub reset_requests: Option<String>,
    pub reset_tokens: Option<String>,
    pub retry_after: Option<Duration>,
}

/// 单次 LLM 采样的网关阶段延迟、传输方式与限流快照。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SampleTelemetry {
    pub model: String,
    pub transport: &'static str,
    pub request_build_ms: u64,
    pub response_headers_ms: u64,
    pub ttft_ms: Option<u64>,
    pub retries: u32,
    pub compressed: bool,
    pub rate_limit: Option<RateLimitHint>,
}

impl SampleTelemetry {
    /// 生成简明的一行性能与限流摘要（供 `/usage` 面板与诊断显示）。
    pub fn summary_line(&self) -> String {
        let mut parts = Vec::new();
        if !self.transport.is_empty() {
            let mut tr = self.transport.to_string();
            if self.compressed {
                tr.push_str("+gzip");
            }
            parts.push(tr);
        }
        if let Some(ttft) = self.ttft_ms {
            parts.push(format!("TTFT {ttft}ms"));
        } else {
            parts.push(format!("响应头 {}ms", self.response_headers_ms));
        }
        if self.retries > 0 {
            parts.push(format!("重试 {}次", self.retries));
        }
        if let Some(rl) = &self.rate_limit {
            let mut quota = Vec::new();
            if let Some(req) = rl.remaining_requests {
                quota.push(format!("req={req}"));
            }
            if let Some(tok) = rl.remaining_tokens {
                quota.push(format!("tok={tok}"));
            }
            if !quota.is_empty() {
                parts.push(format!("余量({})", quota.join(" ")));
            }
        }
        parts.join(" · ")
    }
}

/// 单次 LLM 采样触发重试或自愈恢复时的实时状态提示（仅用于 UI 状态栏显示，不落盘）。
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SampleRetryNotice {
    pub model: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub wait_ms: u64,
    pub reason: String,
}

impl SampleRetryNotice {
    /// 生成供 TUI 状态行 / GUI 提示展示的一句话（例如：`上游限流，退避重试（第 1/2 次 · 等待 1.2s）`）。
    pub fn status_line(&self) -> String {
        let wait = if self.wait_ms >= 1000 {
            format!(" · 等待 {:.1}s", self.wait_ms as f64 / 1000.0)
        } else if self.wait_ms > 0 {
            format!(" · 等待 {}ms", self.wait_ms)
        } else {
            String::new()
        };
        let step = if self.max_attempts > 0 && self.attempt > 0 {
            format!("第 {}/{} 次", self.attempt, self.max_attempts)
        } else if self.attempt > 0 {
            format!("第 {} 次", self.attempt)
        } else {
            "自愈".into()
        };
        if self.reason.trim().is_empty() {
            format!("正在重试（{step}{wait}）")
        } else {
            format!("{}（{step}{wait}）", self.reason.trim())
        }
    }
}

/// 从常见响应头中解析 `RateLimitHint`。
pub fn parse_rate_limit_headers(headers: &HeaderMap, body: &str) -> RateLimitHint {
    RateLimitHint {
        remaining_requests: header_u64(headers, "x-ratelimit-remaining-requests"),
        remaining_tokens: header_u64(headers, "x-ratelimit-remaining-tokens"),
        reset_requests: header_str(headers, "x-ratelimit-reset-requests"),
        reset_tokens: header_str(headers, "x-ratelimit-reset-tokens"),
        retry_after: parse_retry_after(headers, body),
    }
}

fn header_str(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn header_u64(headers: &HeaderMap, name: &str) -> Option<u64> {
    header_str(headers, name)?.parse::<u64>().ok()
}

fn safe_duration_from_secs(secs: f64) -> Option<Duration> {
    if !secs.is_finite() || secs <= 0.0 {
        return None;
    }
    Duration::try_from_secs_f64(secs)
        .ok()
        .filter(|d| !d.is_zero())
}

/// 从响应头（`retry-after-ms`、`retry-after`、`x-ratelimit-reset-requests`）
/// 以及常见错误信息文本（`"Please try again in 11.054s"`）中提取建议重试等待时长。
pub fn parse_retry_after(headers: &HeaderMap, body: &str) -> Option<Duration> {
    if let Some(ms) = header_str(headers, "retry-after-ms").and_then(|s| s.parse::<u64>().ok()) {
        if ms > 0 {
            return Some(Duration::from_millis(ms));
        }
    }
    if let Some(raw) = header_str(headers, "retry-after") {
        if let Ok(secs) = raw.parse::<f64>() {
            if let Some(dur) = safe_duration_from_secs(secs) {
                return Some(dur);
            }
        }
    }
    if let Some(raw) = header_str(headers, "x-ratelimit-reset-requests")
        .or_else(|| header_str(headers, "x-ratelimit-reset-tokens"))
    {
        if let Some(dur) = parse_human_duration(&raw) {
            return Some(dur);
        }
    }
    parse_retry_after_from_text(body)
}

/// 解析 `"250ms"`、`"11.054s"`、`"1m30s"` 这类简短时长字符串。
fn parse_human_duration(raw: &str) -> Option<Duration> {
    let s = raw.trim().to_ascii_lowercase();
    if let Some(ms) = s.strip_suffix("ms") {
        let v = ms.trim().parse::<f64>().ok()?;
        return safe_duration_from_secs(v / 1000.0);
    }
    if s.contains('m') && s.ends_with('s') {
        let (mins, rest) = s.split_once('m')?;
        let secs = rest.strip_suffix('s')?;
        let m = mins.trim().parse::<f64>().ok()?;
        let sec = secs.trim().parse::<f64>().ok()?;
        if !m.is_finite() || !sec.is_finite() || m < 0.0 || sec < 0.0 {
            return None;
        }
        return safe_duration_from_secs(m * 60.0 + sec);
    }
    if let Some(secs) = s.strip_suffix('s') {
        let v = secs.trim().parse::<f64>().ok()?;
        return safe_duration_from_secs(v);
    }
    None
}

/// 从错误消息里提取 `"try again in 11.054s"` / `"retry after 5s"` / `"in 500ms"`。
pub fn parse_retry_after_from_text(body: &str) -> Option<Duration> {
    let lower = body.to_ascii_lowercase();
    for marker in [
        "try again in ",
        "retry after ",
        "retry-after ",
        "retry in ",
        "wait ",
    ] {
        if let Some(pos) = lower.find(marker) {
            let rest = lower[pos + marker.len()..].trim_start();
            let token = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
                .collect::<String>();
            let token = token.trim_end_matches('.');
            if let Some(dur) = parse_human_duration(token) {
                return Some(dur);
            }
            if let Ok(value) = token.parse::<f64>() {
                // 数字后面隔一个空格跟单位词（"20 minutes"、"2 hours"）：按单位换算，
                // 不能当秒——当秒就提前好几十倍重试，白白烧掉重试次数。
                let unit = rest[token.len()..]
                    .trim_start()
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .next()
                    .unwrap_or("");
                let scale = match unit {
                    "ms" | "msec" | "millisecond" | "milliseconds" => 0.001,
                    "" | "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
                    "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
                    "h" | "hr" | "hrs" | "hour" | "hours" => 3600.0,
                    // 别的词（"wait for the …"）不是时长。
                    _ => continue,
                };
                if let Some(dur) = safe_duration_from_secs(value * scale) {
                    return Some(dur);
                }
            }
        }
    }
    None
}

/// 识别各家上游的上下文窗口溢出错误文案。
pub fn is_context_overflow_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "context_length_exceeded",
        "context length exceeded",
        "context window exceeded",
        "context_window_exceeded",
        "maximum context length",
        "max context length",
        "prompt is too long",
        "input is too long for this model",
        "request is too large for the model",
        "exceeds the maximum context",
        "too many tokens",
        "token limit exceeded",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 识别账户额度 / 余额 / 订阅套餐配额耗尽（区别于瞬时速率限流）。
pub fn is_quota_exceeded_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "insufficient_quota",
        "insufficient quota",
        "insufficient_balance",
        "insufficient balance",
        "quota_exceeded",
        "quota exceeded",
        "quota exhausted",
        "usage limit exceeded",
        "usage_limit_reached",
        "subscription_sharing_usage_limit_exceeded",
        "billing_hard_limit_reached",
        "credit balance is too low",
        "credits exhausted",
        "out of credits",
        "exceeded your current quota",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 识别 413 载荷过大或图片参数/解码拒收（可通过剥离历史图片恢复）。
pub fn is_payload_or_image_error(status: u16, text: &str) -> bool {
    if status == 413 {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    [
        "request entity too large",
        "payload too large",
        "body too large",
        "image_parse_error",
        "invalid_image",
        "could not process image",
        "image exceeds",
        "too many images",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// 把非 2xx HTTP 响应归类为 [`LlmFailureKind`]。
pub fn classify_http_failure(status: u16, headers: &HeaderMap, body: &str) -> LlmFailureKind {
    if is_context_overflow_text(body) {
        return LlmFailureKind::ContextWindowExceeded;
    }
    if is_quota_exceeded_text(body) {
        return LlmFailureKind::QuotaExceeded;
    }
    if is_payload_or_image_error(status, body) {
        return LlmFailureKind::PayloadTooLarge;
    }
    match status {
        401 | 403 => LlmFailureKind::Auth,
        408 => LlmFailureKind::Timeout,
        429 => {
            let retry_after_ms = parse_retry_after(headers, body)
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            LlmFailureKind::RateLimit { retry_after_ms }
        }
        500 | 502 | 503 | 504 | 529 => LlmFailureKind::ServerOverloaded,
        _ if status >= 500 => LlmFailureKind::ServerOverloaded,
        _ => LlmFailureKind::InvalidRequest,
    }
}

/// 从纯文本错误消息（例如 SSE 流内 `{"error": ...}` 或 `response.failed`）做归类。
pub fn classify_error_text(text: &str) -> LlmFailureKind {
    if is_context_overflow_text(text) {
        return LlmFailureKind::ContextWindowExceeded;
    }
    if is_quota_exceeded_text(text) {
        return LlmFailureKind::QuotaExceeded;
    }
    if is_payload_or_image_error(0, text) {
        return LlmFailureKind::PayloadTooLarge;
    }
    let lower = text.to_ascii_lowercase();
    if lower.contains("rate_limit")
        || lower.contains("rate limit")
        || lower.contains("too many requests")
        || lower.contains("slow_down")
    {
        let retry_after_ms = parse_retry_after_from_text(text)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        return LlmFailureKind::RateLimit { retry_after_ms };
    }
    if lower.contains("overloaded")
        || lower.contains("server_error")
        || lower.contains("internal error")
        || lower.contains("service unavailable")
        || lower.contains("bad gateway")
    {
        return LlmFailureKind::ServerOverloaded;
    }
    if lower.contains("timeout") || lower.contains("timed out") || lower.contains("超时") {
        return LlmFailureKind::Timeout;
    }
    LlmFailureKind::InvalidRequest
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn distinguishes_transient_rate_limit_from_quota_exhausted() {
        let mut headers = HeaderMap::new();
        headers.insert("retry-after", HeaderValue::from_static("3"));
        let rl = classify_http_failure(
            429,
            &headers,
            r#"{"error":{"code":"rate_limit_exceeded","message":"TPM limit"}}"#,
        );
        assert_eq!(
            rl,
            LlmFailureKind::RateLimit {
                retry_after_ms: Some(3000)
            }
        );
        assert!(rl.is_retryable_by_gateway());

        let quota = classify_http_failure(
            429,
            &HeaderMap::new(),
            r#"{"error":{"code":"subscription_sharing_usage_limit_exceeded","message":"usage limit exceeded"}}"#,
        );
        assert_eq!(quota, LlmFailureKind::QuotaExceeded);
        assert!(!quota.is_retryable_by_gateway());
    }

    #[test]
    fn parses_retry_after_from_headers_and_message_text() {
        let mut h_ms = HeaderMap::new();
        h_ms.insert("retry-after-ms", HeaderValue::from_static("750"));
        assert_eq!(
            parse_retry_after(&h_ms, ""),
            Some(Duration::from_millis(750))
        );

        let mut h_reset = HeaderMap::new();
        h_reset.insert(
            "x-ratelimit-reset-requests",
            HeaderValue::from_static("2.5s"),
        );
        assert_eq!(
            parse_retry_after(&h_reset, ""),
            Some(Duration::from_secs_f64(2.5))
        );

        let msg = "Rate limit reached. Please try again in 11.054s.";
        assert_eq!(
            parse_retry_after(&HeaderMap::new(), msg),
            Some(Duration::from_secs_f64(11.054))
        );
    }

    #[test]
    fn classifies_context_overflow_and_payload_too_large() {
        assert_eq!(
            classify_http_failure(
                400,
                &HeaderMap::new(),
                r#"{"error":{"code":"context_length_exceeded","message":"maximum context length is 128000"}}"#
            ),
            LlmFailureKind::ContextWindowExceeded
        );
        assert_eq!(
            classify_http_failure(413, &HeaderMap::new(), "entity too large"),
            LlmFailureKind::PayloadTooLarge
        );
        assert_eq!(
            classify_http_failure(
                400,
                &HeaderMap::new(),
                r#"{"error":{"code":"image_parse_error","message":"could not process image"}}"#
            ),
            LlmFailureKind::PayloadTooLarge
        );
    }

    #[test]
    fn classifies_sse_error_text() {
        assert_eq!(
            classify_error_text("rate_limit_exceeded: Please try again in 4s."),
            LlmFailureKind::RateLimit {
                retry_after_ms: Some(4000)
            }
        );
        assert_eq!(
            classify_error_text("Anthropic prompt is too long: 210000 tokens > 200000"),
            LlmFailureKind::ContextWindowExceeded
        );
        assert_eq!(
            classify_error_text("The server is overloaded, try again later"),
            LlmFailureKind::ServerOverloaded
        );
    }

    #[test]
    fn formats_sample_retry_notice_status_line() {
        let notice = SampleRetryNotice {
            model: "grok-4".into(),
            attempt: 1,
            max_attempts: 2,
            wait_ms: 1250,
            reason: "上游限流，退避重试".into(),
        };
        assert_eq!(
            notice.status_line(),
            "上游限流，退避重试（第 1/2 次 · 等待 1.2s）"
        );
        let fast = SampleRetryNotice {
            model: "grok-4".into(),
            attempt: 0,
            max_attempts: 2,
            wait_ms: 250,
            reason: "凭据刷新重试".into(),
        };
        assert_eq!(fast.status_line(), "凭据刷新重试（自愈 · 等待 250ms）");
    }

    #[test]
    fn extreme_finite_retry_after_and_human_duration_do_not_panic() {
        let mut h = HeaderMap::new();
        h.insert("retry-after", "1e30".parse().unwrap());
        assert_eq!(parse_retry_after(&h, ""), None);

        let mut h_ms = HeaderMap::new();
        h_ms.insert("x-ratelimit-reset-requests", "1e30ms".parse().unwrap());
        assert_eq!(parse_retry_after(&h_ms, ""), None);

        let mut h_min = HeaderMap::new();
        h_min.insert("x-ratelimit-reset-requests", "1e25m1s".parse().unwrap());
        assert_eq!(parse_retry_after(&h_min, ""), None);

        let mut h_neg = HeaderMap::new();
        h_neg.insert("x-ratelimit-reset-requests", "-1m120s".parse().unwrap());
        assert_eq!(parse_retry_after(&h_neg, ""), None);

        assert_eq!(
            parse_retry_after_from_text("Please try again in 1e30s"),
            None
        );
        assert_eq!(parse_retry_after_from_text("wait 1e30"), None);
    }

    /// 文案里数字和单位隔着空格（"20 minutes"）：按单位换算，不能当成 20 秒提前重试；
    /// 后面跟的不是单位词就不算时长。
    #[test]
    fn text_retry_after_honors_spelled_out_units() {
        assert_eq!(
            parse_retry_after_from_text("Usage limit reached. Try again in 20 minutes."),
            Some(Duration::from_secs(1200))
        );
        assert_eq!(
            parse_retry_after_from_text("please retry after 2 hours"),
            Some(Duration::from_secs(7200))
        );
        assert_eq!(
            parse_retry_after_from_text("Please retry in 41.36s."),
            Some(Duration::from_millis(41360))
        );
        assert_eq!(
            parse_retry_after_from_text("try again in 30 seconds"),
            Some(Duration::from_secs(30))
        );
        assert_eq!(parse_retry_after_from_text("please wait 3 apples"), None);
    }
}
