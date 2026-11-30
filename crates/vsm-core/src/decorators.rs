//! Decorator chain for resilient upstream group fetching.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use crate::domain::RawFetchPayload;
use crate::error::CoreError;
use crate::traits::VendorAdapter;

/// Composable group fetch boundary wrapped by resilience decorators.
#[async_trait]
pub trait GroupFetcher: Send + Sync {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError>;
}

/// Base `GroupFetcher` delegating directly to a `VendorAdapter`.
pub struct AdapterGroupFetcher {
    pub adapter: Arc<dyn VendorAdapter>,
}

impl AdapterGroupFetcher {
    #[must_use]
    pub fn new(adapter: Arc<dyn VendorAdapter>) -> Self {
        Self { adapter }
    }
}

#[async_trait]
impl GroupFetcher for AdapterGroupFetcher {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        self.adapter.fetch_group_raw(external_gid).await
    }
}

/// Enforces per-request timeout around an inner `GroupFetcher`.
pub struct TimeoutDecorator<F> {
    pub inner: F,
    pub timeout: Duration,
}

impl<F> TimeoutDecorator<F> {
    #[must_use]
    pub fn new(inner: F, timeout: Duration) -> Self {
        Self { inner, timeout }
    }
}

#[async_trait]
impl<F: GroupFetcher> GroupFetcher for TimeoutDecorator<F> {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        tokio::time::timeout(self.timeout, self.inner.fetch_group(external_gid))
            .await
            .map_err(|_| {
                CoreError::UpstreamTimeout(format!(
                    "group '{external_gid}' fetch timed out after {:?}",
                    self.timeout
                ))
            })?
    }
}

/// Retries transient network / 429 / 5xx errors with exponential backoff.
pub struct RetryBackoffDecorator<F> {
    pub inner: F,
    pub max_retries: u32,
    pub base_delay: Duration,
}

impl<F> RetryBackoffDecorator<F> {
    #[must_use]
    pub fn new(inner: F, max_retries: u32, base_delay: Duration) -> Self {
        Self {
            inner,
            max_retries,
            base_delay,
        }
    }

    /// Returns `true` only for transient network/timeout, HTTP 429, or HTTP 5xx errors.
    /// Fails fast on non-retryable 4xx, circuit-breaker open, or HTML/parse guard errors.
    #[must_use]
    pub fn is_retryable_error(err: &CoreError) -> bool {
        match err {
            CoreError::UpstreamTimeout(_) => true,
            CoreError::Upstream(msg) => {
                let lower = msg.to_ascii_lowercase();
                if lower.starts_with("circuit breaker open")
                    || lower.contains("empty response body")
                    || lower.contains("unexpected full html")
                    || lower.contains("no server-card")
                    || lower.contains("no product-group")
                {
                    return false;
                }
                if let Some(code) = extract_upstream_http_status(&lower) {
                    return code == 429 || (500..=599).contains(&code);
                }
                true
            }
            _ => false,
        }
    }
}

fn extract_upstream_http_status(lower_msg: &str) -> Option<u16> {
    let idx = lower_msg.find("upstream http ")?;
    let after = &lower_msg[idx + "upstream http ".len()..];
    let code_str: String = after.chars().take_while(char::is_ascii_digit).collect();
    if code_str.is_empty() {
        return None;
    }
    code_str.parse::<u16>().ok()
}

#[async_trait]
impl<F: GroupFetcher> GroupFetcher for RetryBackoffDecorator<F> {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let mut attempt: u32 = 0;
        loop {
            match self.inner.fetch_group(external_gid).await {
                Ok(payload) => return Ok(payload),
                Err(err) => {
                    if attempt >= self.max_retries || !Self::is_retryable_error(&err) {
                        return Err(err);
                    }
                    let shift = attempt.min(10);
                    let factor = 1u32.checked_shl(shift).unwrap_or(1024);
                    let delay = self.base_delay.saturating_mul(factor);
                    attempt = attempt.saturating_add(1);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CircuitState {
    Closed { consecutive_failures: u32 },
    Open { opened_at: Instant },
    HalfOpen { probe_in_flight: bool },
}

struct HalfOpenProbeGuard<'a> {
    state: &'a Mutex<CircuitState>,
    armed: bool,
}

impl<'a> HalfOpenProbeGuard<'a> {
    fn new(state: &'a Mutex<CircuitState>) -> Self {
        Self { state, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for HalfOpenProbeGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(*guard, CircuitState::HalfOpen { .. }) {
                *guard = CircuitState::HalfOpen {
                    probe_in_flight: false,
                };
            }
        }
    }
}

/// Short-circuits repeated failures for an unhealthy upstream vendor.
pub struct CircuitBreakerDecorator<F> {
    pub inner: F,
    pub failure_threshold: u32,
    pub open_duration: Duration,
    state: Mutex<CircuitState>,
}

impl<F> CircuitBreakerDecorator<F> {
    #[must_use]
    pub fn new(inner: F, failure_threshold: u32, open_duration: Duration) -> Self {
        Self {
            inner,
            failure_threshold: failure_threshold.max(1),
            open_duration,
            state: Mutex::new(CircuitState::Closed {
                consecutive_failures: 0,
            }),
        }
    }

    /// Returns `true` when the circuit is currently open and rejecting calls.
    #[must_use]
    pub fn is_open(&self) -> bool {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        matches!(*guard, CircuitState::Open { opened_at } if opened_at.elapsed() < self.open_duration)
    }

    fn acquire_permit(&self, external_gid: &str) -> Result<bool, CoreError> {
        if self.open_duration.is_zero() {
            return Ok(false);
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match *guard {
            CircuitState::Closed { .. } => Ok(false),
            CircuitState::Open { opened_at } => {
                if opened_at.elapsed() < self.open_duration {
                    Err(CoreError::Upstream(format!(
                        "circuit breaker open for group '{external_gid}'"
                    )))
                } else {
                    *guard = CircuitState::HalfOpen {
                        probe_in_flight: true,
                    };
                    Ok(true)
                }
            }
            CircuitState::HalfOpen { probe_in_flight } => {
                if probe_in_flight {
                    Err(CoreError::Upstream(format!(
                        "circuit breaker open (half-open probe in flight) for group '{external_gid}'"
                    )))
                } else {
                    *guard = CircuitState::HalfOpen {
                        probe_in_flight: true,
                    };
                    Ok(true)
                }
            }
        }
    }

    fn record_success(&self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = CircuitState::Closed {
            consecutive_failures: 0,
        };
    }

    fn record_failure(&self, is_half_open: bool, counts_as_upstream_failure: bool) {
        if self.open_duration.is_zero() {
            return;
        }
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !counts_as_upstream_failure {
            if is_half_open {
                *guard = CircuitState::HalfOpen {
                    probe_in_flight: false,
                };
            }
            return;
        }
        if is_half_open {
            *guard = CircuitState::Open {
                opened_at: Instant::now(),
            };
            return;
        }
        let next_failures = match *guard {
            CircuitState::Closed {
                consecutive_failures,
            } => consecutive_failures.saturating_add(1),
            CircuitState::Open { .. } | CircuitState::HalfOpen { .. } => {
                self.failure_threshold.max(1)
            }
        };
        if next_failures >= self.failure_threshold.max(1) {
            *guard = CircuitState::Open {
                opened_at: Instant::now(),
            };
        } else {
            *guard = CircuitState::Closed {
                consecutive_failures: next_failures,
            };
        }
    }
}

#[async_trait]
impl<F: GroupFetcher> GroupFetcher for CircuitBreakerDecorator<F> {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let is_half_open = self.acquire_permit(external_gid)?;
        let mut probe_guard = if is_half_open {
            Some(HalfOpenProbeGuard::new(&self.state))
        } else {
            None
        };

        let result = self.inner.fetch_group(external_gid).await;

        if let Some(guard) = probe_guard.as_mut() {
            guard.disarm();
        }

        match &result {
            Ok(_) => self.record_success(),
            Err(err) => {
                let upstream_failure =
                    matches!(err, CoreError::Upstream(_) | CoreError::UpstreamTimeout(_));
                self.record_failure(is_half_open, upstream_failure);
            }
        }

        result
    }
}

/// Snapshot of request counts and latest latency observed by `TracingMetricsDecorator`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FetchMetricsSnapshot {
    pub total_requests: u64,
    pub total_failures: u64,
    pub last_latency_ms: u64,
}

#[derive(Default)]
struct FetchMetrics {
    total_requests: AtomicU64,
    total_failures: AtomicU64,
    last_latency_ms: AtomicU64,
}

/// Records structured tracing spans and timing metrics around `fetch_group`.
pub struct TracingMetricsDecorator<F> {
    pub inner: F,
    pub vendor_slug: String,
    metrics: Arc<FetchMetrics>,
}

impl<F> TracingMetricsDecorator<F> {
    #[must_use]
    pub fn new(inner: F, vendor_slug: impl Into<String>) -> Self {
        Self {
            inner,
            vendor_slug: vendor_slug.into(),
            metrics: Arc::new(FetchMetrics::default()),
        }
    }

    /// Returns a point-in-time snapshot of fetch metrics.
    #[must_use]
    pub fn metrics(&self) -> FetchMetricsSnapshot {
        FetchMetricsSnapshot {
            total_requests: self.metrics.total_requests.load(Ordering::Relaxed),
            total_failures: self.metrics.total_failures.load(Ordering::Relaxed),
            last_latency_ms: self.metrics.last_latency_ms.load(Ordering::Relaxed),
        }
    }
}

#[async_trait]
impl<F: GroupFetcher> GroupFetcher for TracingMetricsDecorator<F> {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let started = Instant::now();
        self.metrics.total_requests.fetch_add(1, Ordering::Relaxed);
        let result = self.inner.fetch_group(external_gid).await;
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.metrics
            .last_latency_ms
            .store(latency_ms, Ordering::Relaxed);

        match &result {
            Ok(payload) => {
                tracing::debug!(
                    vendor = %self.vendor_slug,
                    external_gid = %external_gid,
                    status_code = payload.status_code,
                    payload_bytes = payload.bytes.len(),
                    latency_ms,
                    "fetched vendor group"
                );
            }
            Err(err) => {
                self.metrics.total_failures.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(
                    vendor = %self.vendor_slug,
                    external_gid = %external_gid,
                    error_code = %err.error_code(),
                    latency_ms,
                    error = %err,
                    "failed to fetch vendor group"
                );
            }
        }

        result
    }
}

/// Composes the full resilience chain:
/// `TracingMetrics(CircuitBreaker(RetryBackoff(Timeout(AdapterGroupFetcher))))`.
#[must_use]
pub fn build_resilient_fetcher(
    adapter: Arc<dyn VendorAdapter>,
    timeout: Duration,
    max_retries: u32,
    retry_base_delay: Duration,
    failure_threshold: u32,
    open_duration: Duration,
) -> Arc<dyn GroupFetcher> {
    let vendor_slug = adapter.vendor_slug().to_owned();
    let base = AdapterGroupFetcher::new(adapter);
    let timed = TimeoutDecorator::new(base, timeout);
    let retried = RetryBackoffDecorator::new(timed, max_retries, retry_base_delay);
    let circuit = CircuitBreakerDecorator::new(retried, failure_threshold, open_duration);
    Arc::new(TracingMetricsDecorator::new(circuit, vendor_slug))
}
