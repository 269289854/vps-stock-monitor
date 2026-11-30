//! Polling strategy implementations controlling jitter and group concurrency.

use std::time::Duration;

use rand::Rng;

use crate::constants::{
    DEFAULT_GROUP_CONCURRENCY, DEFAULT_POLL_INTERVAL_SECS, DEFAULT_POLL_JITTER_SECS,
};
use crate::traits::PollingStrategy;

/// Jittered polling strategy enforcing `base_interval ± jitter` and concurrency cap.
#[derive(Debug, Clone)]
pub struct JitteredPollingStrategy {
    pub base_interval: Duration,
    pub jitter: Duration,
    pub concurrency: usize,
}

impl JitteredPollingStrategy {
    /// Creates a new `JitteredPollingStrategy` with bounded concurrency (`>= 1`).
    #[must_use]
    pub fn new(base_interval: Duration, jitter: Duration, concurrency: usize) -> Self {
        Self {
            base_interval,
            jitter,
            concurrency: concurrency.max(1),
        }
    }

    /// Computes the next delay using `self.base_interval`.
    #[must_use]
    pub fn next_default_delay(&self, consecutive_failures: i32) -> Duration {
        self.next_delay(self.base_interval, consecutive_failures)
    }
}

impl Default for JitteredPollingStrategy {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(DEFAULT_POLL_INTERVAL_SECS),
            Duration::from_secs(DEFAULT_POLL_JITTER_SECS),
            DEFAULT_GROUP_CONCURRENCY,
        )
    }
}

impl PollingStrategy for JitteredPollingStrategy {
    fn next_delay(&self, base_interval: Duration, consecutive_failures: i32) -> Duration {
        let base_ms = i64::try_from(base_interval.as_millis()).unwrap_or(i64::MAX);
        let jitter_ms = i64::try_from(self.jitter.as_millis()).unwrap_or(i64::MAX);
        let offset_ms = if jitter_ms > 0 {
            rand::thread_rng().gen_range(-jitter_ms..=jitter_ms)
        } else {
            0
        };
        let penalty_secs = u64::try_from(consecutive_failures.clamp(0, 6)).unwrap_or(0) * 15;
        let final_ms = u64::try_from(base_ms.saturating_add(offset_ms).max(1000)).unwrap_or(1000);
        Duration::from_millis(final_ms).saturating_add(Duration::from_secs(penalty_secs))
    }

    fn group_concurrency(&self) -> usize {
        self.concurrency
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_strategy_bounds_and_concurrency() {
        let strategy = JitteredPollingStrategy::default();
        assert_eq!(strategy.group_concurrency(), DEFAULT_GROUP_CONCURRENCY);
        for _ in 0..100 {
            let delay = strategy.next_default_delay(0);
            assert!(delay >= Duration::from_secs(50));
            assert!(delay <= Duration::from_secs(70));
        }
    }

    #[test]
    fn zero_concurrency_clamped_and_zero_jitter_is_exact() {
        let strategy = JitteredPollingStrategy::new(Duration::from_secs(45), Duration::ZERO, 0);
        assert_eq!(strategy.group_concurrency(), 1);
        assert_eq!(strategy.next_default_delay(0), Duration::from_secs(45));
        assert_eq!(strategy.next_default_delay(-3), Duration::from_secs(45));
        assert_eq!(strategy.next_default_delay(2), Duration::from_secs(75));
        assert_eq!(strategy.next_default_delay(10), Duration::from_secs(135));
    }

    #[test]
    fn min_floor_and_saturation_do_not_panic() {
        let strategy =
            JitteredPollingStrategy::new(Duration::from_millis(200), Duration::from_secs(5), 2);
        let delay = strategy.next_default_delay(0);
        assert!(delay >= Duration::from_secs(1));

        let extreme = JitteredPollingStrategy::new(Duration::MAX, Duration::from_secs(10), 1);
        let max_delay = extreme.next_default_delay(6);
        assert!(max_delay >= Duration::from_secs(90));
    }
}
