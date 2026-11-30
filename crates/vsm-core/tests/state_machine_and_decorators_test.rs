mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use uuid::Uuid;

use vsm_core::constants::FAULT_ALERT_CONSECUTIVE_FAILURES;
use vsm_core::decorators::{
    build_resilient_fetcher, CircuitBreakerDecorator, GroupFetcher, RetryBackoffDecorator,
    TimeoutDecorator, TracingMetricsDecorator,
};
use vsm_core::domain::{DiscoveredGroup, ParsedProduct, RawFetchPayload, StockStatus};
use vsm_core::error::CoreError;
use vsm_core::state_machine::{StateTransitionEngine, TransitionAction};
use vsm_core::traits::VendorAdapter;

use common::sample_target;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn sample_parsed(stock_status: StockStatus, price_cents: i64) -> ParsedProduct {
    ParsedProduct {
        external_pid: "356".to_owned(),
        name: "CVM EPYC LACN2 X2".to_owned(),
        specs: vec!["2 Cpu".to_owned()],
        stock_status,
        price_amount_cents: price_cents,
        price_currency: "USD".to_owned(),
        billing_cycle: "monthly".to_owned(),
        price_display: format!("$ {}.{:02}  USD", price_cents / 100, price_cents % 100),
        order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
        store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
    }
}

#[test]
fn state_machine_cold_start_and_restock_cooldown_and_price_drop() -> TestResult {
    let group_id = Uuid::new_v4();
    let t0 = Utc::now();

    // 1. Cold start Unknown -> OutOfStock: default alert toggles are false, silent init + initial price_history, zero alerts.
    let unknown = sample_target(group_id, StockStatus::Unknown, None);
    assert!(!unknown.restock_alert_enabled);
    assert!(!unknown.price_alert_enabled);
    let out1 =
        StateTransitionEngine::evaluate(&unknown, &sample_parsed(StockStatus::OutOfStock, 798), t0);
    assert_eq!(out1.next_target.stock_status, StockStatus::OutOfStock);
    assert_eq!(out1.next_target.lowest_price_amount_cents, Some(798));
    assert_eq!(out1.next_target.highest_price_amount_cents, Some(798));
    assert!(out1
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::AppendStockEvent(_))));
    assert!(out1
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::AppendPriceHistory(_))));
    assert!(!out1.actions.iter().any(|a| matches!(
        a,
        TransitionAction::EmitRestockAlert { .. } | TransitionAction::EmitPriceDropAlert { .. }
    )));

    // 1b. With default false flags, restock & price drop still record events/history without emitting alerts.
    let suppressed_restock = StateTransitionEngine::evaluate(
        &out1.next_target,
        &sample_parsed(StockStatus::InStock, 699),
        t0 + ChronoDuration::seconds(30),
    );
    assert_eq!(
        suppressed_restock.next_target.stock_status,
        StockStatus::InStock
    );
    assert_eq!(suppressed_restock.next_target.price_amount_cents, Some(699));
    assert!(suppressed_restock
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::AppendStockEvent(_))));
    assert!(suppressed_restock
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::AppendPriceHistory(_))));
    assert!(!suppressed_restock.actions.iter().any(|a| matches!(
        a,
        TransitionAction::EmitRestockAlert { .. } | TransitionAction::EmitPriceDropAlert { .. }
    )));

    // Enable both alert toggles for restock & price-drop alert tests below.
    let mut armed_oos = out1.next_target;
    armed_oos.restock_alert_enabled = true;
    armed_oos.price_alert_enabled = true;

    // 2. OutOfStock -> InStock: emits restock alert once, suppresses within 1800s cooldown.
    let t1 = t0 + ChronoDuration::seconds(60);
    let out2 =
        StateTransitionEngine::evaluate(&armed_oos, &sample_parsed(StockStatus::InStock, 798), t1);
    assert!(out2
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitRestockAlert { .. })));
    assert_eq!(out2.next_target.last_restock_alert_at, Some(t1));

    // Drop back to OOS then restock within cooldown (t1 + 300s < 1800s).
    let t2 = t1 + ChronoDuration::seconds(100);
    let out_oos = StateTransitionEngine::evaluate(
        &out2.next_target,
        &sample_parsed(StockStatus::OutOfStock, 798),
        t2,
    );
    let t3 = t1 + ChronoDuration::seconds(300);
    let out3 = StateTransitionEngine::evaluate(
        &out_oos.next_target,
        &sample_parsed(StockStatus::InStock, 798),
        t3,
    );
    assert!(!out3
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitRestockAlert { .. })));

    // 3. Restock after cooldown elapses (>= 1800s) emits again.
    let t4 = t1 + ChronoDuration::seconds(1801);
    let out_oos2 = StateTransitionEngine::evaluate(
        &out3.next_target,
        &sample_parsed(StockStatus::OutOfStock, 798),
        t4 - ChronoDuration::seconds(10),
    );
    let out4 = StateTransitionEngine::evaluate(
        &out_oos2.next_target,
        &sample_parsed(StockStatus::InStock, 798),
        t4,
    );
    assert!(out4
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitRestockAlert { .. })));

    // 4. Price increase updates highest, no price-drop alert.
    let t5 = t4 + ChronoDuration::seconds(60);
    let out5 = StateTransitionEngine::evaluate(
        &out4.next_target,
        &sample_parsed(StockStatus::InStock, 998),
        t5,
    );
    assert_eq!(out5.next_target.highest_price_amount_cents, Some(998));
    assert_eq!(out5.next_target.lowest_price_amount_cents, Some(798));
    assert!(!out5
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitPriceDropAlert { .. })));

    // 5. Price drop emits EmitPriceDropAlert and updates lowest.
    let t6 = t5 + ChronoDuration::seconds(60);
    let out6 = StateTransitionEngine::evaluate(
        &out5.next_target,
        &sample_parsed(StockStatus::InStock, 650),
        t6,
    );
    assert_eq!(out6.next_target.lowest_price_amount_cents, Some(650));
    assert!(out6.actions.iter().any(|a| matches!(
        a,
        TransitionAction::EmitPriceDropAlert {
            previous_cents: 998,
            current_cents: 650,
            ..
        }
    )));

    // 6. Target price trigger when price_alert_enabled = true and price <= target_price_cents.
    let mut with_target = out6.next_target;
    with_target.target_price_cents = Some(700);
    with_target.last_price_alert_at = None;
    let t7 = t6 + ChronoDuration::seconds(2000);
    let out7 = StateTransitionEngine::evaluate(
        &with_target,
        &sample_parsed(StockStatus::InStock, 650),
        t7,
    );
    assert!(out7
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitPriceDropAlert { .. })));

    Ok(())
}

#[test]
fn state_machine_fault_alert_fires_once_at_5_and_recovers() -> TestResult {
    let mut target = sample_target(Uuid::new_v4(), StockStatus::InStock, Some(798));
    let mut now = Utc::now();

    for step in 1..=7 {
        now += ChronoDuration::seconds(60);
        let out = StateTransitionEngine::evaluate_failure(&target, "upstream timeout", now);
        target = out.next_target;
        assert_eq!(target.consecutive_failures, step);
        let has_fault = out
            .actions
            .iter()
            .any(|a| matches!(a, TransitionAction::EmitFaultAlert { .. }));
        assert_eq!(has_fault, step == FAULT_ALERT_CONSECUTIVE_FAILURES);
    }

    now += ChronoDuration::seconds(60);
    let recovered =
        StateTransitionEngine::evaluate(&target, &sample_parsed(StockStatus::InStock, 798), now);
    assert_eq!(recovered.next_target.consecutive_failures, 0);
    assert!(recovered
        .actions
        .iter()
        .any(|a| matches!(a, TransitionAction::EmitRecovery { .. })));

    Ok(())
}

struct MockFetcher {
    attempts: AtomicU32,
    fail_until: u32,
    status_code_error: Option<u16>,
    delay: Duration,
}

#[async_trait]
impl GroupFetcher for MockFetcher {
    async fn fetch_group(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let count = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if count <= self.fail_until {
            if let Some(code) = self.status_code_error {
                return Err(CoreError::Upstream(format!(
                    "upstream HTTP {code} for group '{external_gid}'"
                )));
            }
            return Err(CoreError::UpstreamTimeout("stalled".to_owned()));
        }
        Ok(RawFetchPayload {
            bytes: Bytes::from_static(b"<li>ok</li>"),
            sha256_hex: "0".repeat(64),
            fetched_at: Utc::now(),
            status_code: 200,
        })
    }
}

struct MockAdapter {
    calls: AtomicU32,
}

#[async_trait]
impl VendorAdapter for MockAdapter {
    fn vendor_slug(&self) -> &'static str {
        "mock"
    }

    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
        Ok(Vec::new())
    }

    async fn fetch_group_raw(&self, _external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        let count = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if count <= 2 {
            return Err(CoreError::Upstream("upstream HTTP 503".to_owned()));
        }
        Ok(RawFetchPayload {
            bytes: Bytes::from_static(b"<li>ok</li>"),
            sha256_hex: "a".repeat(64),
            fetched_at: Utc::now(),
            status_code: 200,
        })
    }

    fn parse_group(&self, _gid: &str, _html: &str) -> Result<Vec<ParsedProduct>, CoreError> {
        Ok(Vec::new())
    }
}

#[tokio::test]
async fn decorators_retry_only_transient_and_circuit_breaker_recovers() -> TestResult {
    // 1. Timeout decorator catches slow inner fetch.
    let slow = TimeoutDecorator::new(
        MockFetcher {
            attempts: AtomicU32::new(0),
            fail_until: 0,
            status_code_error: None,
            delay: Duration::from_millis(200),
        },
        Duration::from_millis(20),
    );
    assert!(matches!(
        slow.fetch_group("33").await,
        Err(CoreError::UpstreamTimeout(_))
    ));

    // 2. RetryBackoff retries 503 up to max_retries and succeeds on attempt 3.
    let retry_503 = RetryBackoffDecorator::new(
        MockFetcher {
            attempts: AtomicU32::new(0),
            fail_until: 2,
            status_code_error: Some(503),
            delay: Duration::ZERO,
        },
        2,
        Duration::from_millis(1),
    );
    assert!(retry_503.fetch_group("33").await.is_ok());
    assert_eq!(retry_503.inner.attempts.load(Ordering::SeqCst), 3);

    // 3. RetryBackoff fails fast on 404 (1 attempt only).
    let fail_404 = RetryBackoffDecorator::new(
        MockFetcher {
            attempts: AtomicU32::new(0),
            fail_until: 5,
            status_code_error: Some(404),
            delay: Duration::ZERO,
        },
        3,
        Duration::from_millis(1),
    );
    assert!(fail_404.fetch_group("33").await.is_err());
    assert_eq!(fail_404.inner.attempts.load(Ordering::SeqCst), 1);

    // 4. CircuitBreaker opens after threshold=2, short-circuits, then closes after open_duration.
    let cb = CircuitBreakerDecorator::new(
        MockFetcher {
            attempts: AtomicU32::new(0),
            fail_until: 2,
            status_code_error: Some(502),
            delay: Duration::ZERO,
        },
        2,
        Duration::from_millis(30),
    );
    assert!(cb.fetch_group("33").await.is_err());
    assert!(!cb.is_open());
    assert!(cb.fetch_group("33").await.is_err());
    assert!(cb.is_open());

    let short_circuited = cb
        .fetch_group("33")
        .await
        .err()
        .ok_or("expected open circuit")?;
    assert!(short_circuited.to_string().contains("circuit breaker open"));
    assert_eq!(cb.inner.attempts.load(Ordering::SeqCst), 2);

    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(cb.fetch_group("33").await.is_ok());
    assert!(!cb.is_open());

    // 5. TracingMetrics + full composed resilient fetcher.
    let traced = TracingMetricsDecorator::new(
        MockFetcher {
            attempts: AtomicU32::new(0),
            fail_until: 1,
            status_code_error: Some(500),
            delay: Duration::ZERO,
        },
        "cstserver",
    );
    assert!(traced.fetch_group("33").await.is_err());
    assert!(traced.fetch_group("33").await.is_ok());
    let snap = traced.metrics();
    assert_eq!(snap.total_requests, 2);
    assert_eq!(snap.total_failures, 1);

    let resilient = build_resilient_fetcher(
        Arc::new(MockAdapter {
            calls: AtomicU32::new(0),
        }),
        Duration::from_secs(1),
        2,
        Duration::from_millis(1),
        3,
        Duration::from_secs(5),
    );
    assert!(resilient.fetch_group("33").await.is_ok());

    Ok(())
}
