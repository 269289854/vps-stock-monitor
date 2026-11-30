#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::watch;
use tower::ServiceExt;
use uuid::Uuid;
use vsm_core::adapter::VendorRegistry;
use vsm_core::domain::{
    DiscoveredGroup, FlushStatusRecord, GroupProbeOutcome, MonitorGroup, MonitorTarget,
    NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent, ParsedProduct, RawFetchPayload,
    RouteType, StockStatus, TargetFilterQuery, UserRecord, WriteBehindBatch,
};
use vsm_core::error::CoreError;
use vsm_core::events::MonitorEventBus;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::{AuditLogRepository, VendorAdapter};
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::build_router_with_state;
use vsm_server::config::ServerConfig;
use vsm_server::flusher::BatchFlushSink;
use vsm_server::repo::pg::PgFlushOutcome;
use vsm_server::repo::seed::seed_cstserver_catalog;
use vsm_server::scheduler::{GroupProber, SchedulerController};

use common::{build_test_app_state, with_loopback_connect_info, CountingRepositoryStore};

struct InMemoryFlushSink {
    audit_logs: Arc<dyn AuditLogRepository>,
}

#[async_trait]
impl BatchFlushSink for InMemoryFlushSink {
    async fn flush_batch(&self, batch: &WriteBehindBatch) -> Result<PgFlushOutcome, CoreError> {
        for entry in &batch.audit_logs {
            let _ = self.audit_logs.append_audit_log(entry.clone()).await?;
        }
        Ok(PgFlushOutcome {
            groups_flushed: batch.groups.len(),
            targets_flushed: batch.targets.len(),
            stock_events_flushed: batch.stock_events.len(),
            price_history_flushed: batch.price_history.len(),
            audit_logs_flushed: batch.audit_logs.len(),
        })
    }
}

struct DelayInjectingWriteBehindStore {
    inner: InMemoryWriteBehindStore,
    pop_delay: Duration,
    push_delay: Duration,
    probe_delay: Duration,
    pop_entered: watch::Sender<bool>,
    push_entered: watch::Sender<bool>,
    probe_entered: watch::Sender<bool>,
    fail_pop: AtomicBool,
    fail_push: AtomicBool,
    fail_probe: AtomicBool,
}

impl DelayInjectingWriteBehindStore {
    fn new(pop_delay: Duration, push_delay: Duration, probe_delay: Duration) -> Self {
        let (pop_entered, _) = watch::channel(false);
        let (push_entered, _) = watch::channel(false);
        let (probe_entered, _) = watch::channel(false);
        Self {
            inner: InMemoryWriteBehindStore::new(),
            pop_delay,
            push_delay,
            probe_delay,
            pop_entered,
            push_entered,
            probe_entered,
            fail_pop: AtomicBool::new(false),
            fail_push: AtomicBool::new(false),
            fail_probe: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl WriteBehindStore for DelayInjectingWriteBehindStore {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        if self.fail_probe.load(Ordering::Acquire) {
            return Err(CoreError::Internal(
                "simulated Redis probe failure".to_owned(),
            ));
        }
        self.inner
            .record_probe_write_behind(group, targets, stock_events, price_history, audit_logs)
            .await?;
        let _ = self.probe_entered.send(true);
        if !self.probe_delay.is_zero() {
            tokio::time::sleep(self.probe_delay).await;
        }
        Ok(())
    }

    async fn upsert_group_hot(&self, group: &MonitorGroup) -> Result<(), CoreError> {
        self.inner.upsert_group_hot(group).await
    }

    async fn upsert_target_hot(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        self.inner.upsert_target_hot(target).await
    }

    async fn push_stock_events(&self, events: &[NewStockEvent]) -> Result<(), CoreError> {
        self.inner.push_stock_events(events).await
    }

    async fn push_price_history(&self, entries: &[NewPriceHistoryEntry]) -> Result<(), CoreError> {
        self.inner.push_price_history(entries).await
    }

    async fn push_audit_logs(&self, logs: &[NewAuditLogEntry]) -> Result<(), CoreError> {
        if self.fail_push.load(Ordering::Acquire) {
            return Err(CoreError::Internal(
                "simulated Redis RPUSH failure".to_owned(),
            ));
        }
        self.inner.push_audit_logs(logs).await?;
        let _ = self.push_entered.send(true);
        if !self.push_delay.is_zero() {
            tokio::time::sleep(self.push_delay).await;
        }
        Ok(())
    }

    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
        self.inner.list_groups_hot().await
    }

    async fn list_targets_hot(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        self.inner.list_targets_hot(filter).await
    }

    async fn get_pending_stock_events(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewStockEvent>, CoreError> {
        self.inner.get_pending_stock_events(target_id).await
    }

    async fn get_pending_price_history(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewPriceHistoryEntry>, CoreError> {
        self.inner.get_pending_price_history(target_id).await
    }

    async fn get_cached_user(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        self.inner.get_cached_user(oidc_sub).await
    }

    async fn set_cached_user(&self, user: &UserRecord, ttl: Duration) -> Result<(), CoreError> {
        self.inner.set_cached_user(user, ttl).await
    }

    async fn pop_flush_batch(&self) -> Result<WriteBehindBatch, CoreError> {
        if self.fail_pop.load(Ordering::Acquire) {
            return Err(CoreError::Internal(
                "simulated Redis EVAL failure".to_owned(),
            ));
        }
        let batch = self.inner.pop_flush_batch().await?;
        let _ = self.pop_entered.send(true);
        if !self.pop_delay.is_zero() {
            tokio::time::sleep(self.pop_delay).await;
        }
        Ok(batch)
    }

    async fn get_flush_status(&self) -> Result<Option<FlushStatusRecord>, CoreError> {
        self.inner.get_flush_status().await
    }

    async fn set_flush_status(&self, status: &FlushStatusRecord) -> Result<(), CoreError> {
        self.inner.set_flush_status(status).await
    }

    async fn warmup_if_empty(
        &self,
        groups: &[MonitorGroup],
        targets: &[MonitorTarget],
    ) -> Result<bool, CoreError> {
        self.inner.warmup_if_empty(groups, targets).await
    }
}

fn sample_audit_log(target_id: Uuid, event_type: &str) -> NewAuditLogEntry {
    NewAuditLogEntry {
        event_type: event_type.to_owned(),
        channel_type: None,
        vendor_slug: Some("cstserver".to_owned()),
        group_id: None,
        target_id: Some(target_id),
        actor_sub: None,
        recipient_summary: None,
        status: "recorded".to_owned(),
        message: Some("concurrent test alert".to_owned()),
        metadata: serde_json::json!({ "seq": 1 }),
    }
}

#[tokio::test]
async fn race1_concurrent_push_overlapping_pop_flush_never_drops_unflushed_alert() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    let flush_sink = Arc::new(InMemoryFlushSink {
        audit_logs: Arc::clone(&repos.audit_logs),
    });

    // Simulate slow Redis EVAL inside pop_flush_batch()
    let delayed_wb = Arc::new(DelayInjectingWriteBehindStore::new(
        Duration::from_millis(80),
        Duration::ZERO,
        Duration::ZERO,
    ));

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        Arc::clone(&delayed_wb) as Arc<dyn WriteBehindStore>,
        Some(flush_sink),
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state.clone());

    let mut pop_rx = delayed_wb.pop_entered.subscribe();
    let flusher = Arc::clone(&state.flusher);
    let pop_task = tokio::spawn(async move { flusher.flush_now().await });

    // Wait until pop_flush_batch() has popped empty inner batch and is sleeping while holding sync_lock
    pop_rx.changed().await.unwrap();

    // Verify GET /api/v1/alerts does NOT block on sync_lock during slow inner pop
    let non_blocking_resp = tokio::time::timeout(
        Duration::from_millis(25),
        app.clone().oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        )),
    )
    .await
    .expect("GET /api/v1/alerts must not block on sync_lock during slow Redis pop")
    .unwrap();
    assert_eq!(non_blocking_resp.status(), StatusCode::OK);

    // Concurrently push an audit log while pop_flush_batch() is still in flight
    let wb_for_push = Arc::clone(&state.write_behind);
    let target_id = Uuid::new_v4();
    let push_task = tokio::spawn(async move {
        wb_for_push
            .push_audit_logs(&[sample_audit_log(target_id, "alert_restock_race1")])
            .await
    });

    let flush_status = pop_task.await.unwrap().unwrap();
    push_task.await.unwrap().unwrap();

    assert_eq!(flush_status.last_flush_status, "empty");
    assert_eq!(flush_status.audit_logs_flushed, 0);

    // Unflushed alert MUST still be visible in GET /api/v1/alerts (exact count 1)
    let alerts_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(alerts_resp.status(), StatusCode::OK);
    let alerts_json: Vec<serde_json::Value> =
        serde_json::from_slice(&alerts_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(alerts_json.len(), 1);
    assert_eq!(alerts_json[0]["eventType"], "alert_restock_race1");

    // And the un-flushed alert must still exist in inner Redis store for the next flush
    let remaining = delayed_wb.inner.pop_flush_batch().await.unwrap();
    assert_eq!(remaining.audit_logs.len(), 1);
}

#[tokio::test]
async fn race2_concurrent_pop_flush_overlapping_push_never_duplicates_alert() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    let flush_sink = Arc::new(InMemoryFlushSink {
        audit_logs: Arc::clone(&repos.audit_logs),
    });

    // Simulate slow Redis RPUSH return inside push_audit_logs()
    let delayed_wb = Arc::new(DelayInjectingWriteBehindStore::new(
        Duration::ZERO,
        Duration::from_millis(80),
        Duration::ZERO,
    ));

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        Arc::clone(&delayed_wb) as Arc<dyn WriteBehindStore>,
        Some(flush_sink),
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state.clone());

    let mut push_rx = delayed_wb.push_entered.subscribe();
    let wb_for_push = Arc::clone(&state.write_behind);
    let target_id = Uuid::new_v4();
    let push_task = tokio::spawn(async move {
        wb_for_push
            .push_audit_logs(&[sample_audit_log(target_id, "alert_restock_race2")])
            .await
    });

    // Wait until inner.push_audit_logs() has written to Redis, before mirror_audit_logs() runs
    push_rx.changed().await.unwrap();

    // Concurrently trigger POST /api/v1/admin/flush-now
    let app_for_flush = app.clone();
    let flush_task = tokio::spawn(async move {
        app_for_flush
            .oneshot(with_loopback_connect_info(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/v1/admin/flush-now")
                    .body(Body::empty())
                    .unwrap(),
            ))
            .await
    });

    push_task.await.unwrap().unwrap();
    let flush_resp = flush_task.await.unwrap().unwrap();
    assert_eq!(flush_resp.status(), StatusCode::OK);
    let flush_json: serde_json::Value =
        serde_json::from_slice(&flush_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(flush_json["auditLogsFlushed"], 1);

    // After flushing to PG, GET /api/v1/alerts MUST return exact count 1 (no duplicate!)
    let alerts_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(alerts_resp.status(), StatusCode::OK);
    let alerts_json: Vec<serde_json::Value> =
        serde_json::from_slice(&alerts_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(alerts_json.len(), 1);
    assert_eq!(alerts_json[0]["eventType"], "alert_restock_race2");
}

#[tokio::test]
async fn server_write_behind_error_paths_and_probe_serialization_are_consistent() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    let flush_sink = Arc::new(InMemoryFlushSink {
        audit_logs: Arc::clone(&repos.audit_logs),
    });

    let delayed_wb = Arc::new(DelayInjectingWriteBehindStore::new(
        Duration::ZERO,
        Duration::ZERO,
        Duration::from_millis(80),
    ));

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        Arc::clone(&delayed_wb) as Arc<dyn WriteBehindStore>,
        Some(flush_sink),
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );

    // 1. Failing push_audit_logs / record_probe_write_behind MUST NOT append to pending_audit_logs
    delayed_wb.fail_push.store(true, Ordering::Release);
    let err_push = state
        .write_behind
        .push_audit_logs(&[sample_audit_log(Uuid::new_v4(), "should_not_mirror")])
        .await;
    assert!(err_push.is_err());
    assert!(state
        .server_write_behind
        .get_pending_audit_logs()
        .await
        .unwrap()
        .is_empty());
    delayed_wb.fail_push.store(false, Ordering::Release);

    let now = Utc::now();
    let group = MonitorGroup {
        id: Uuid::new_v4(),
        vendor_slug: "cstserver".to_owned(),
        external_gid: "33".to_owned(),
        name: "LA CN2".to_owned(),
        icon_url: None,
        region_code: "us-lax".to_owned(),
        china_optimized: true,
        route_types: vec![RouteType::Cn2Gia],
        enabled: true,
        poll_interval_secs: 60,
        last_hash: None,
        last_probed_at: Some(now),
        last_checkpoint_at: None,
        consecutive_failures: 0,
        last_error: None,
        created_at: now,
        updated_at: now,
    };

    delayed_wb.fail_probe.store(true, Ordering::Release);
    let err_probe = state
        .write_behind
        .record_probe_write_behind(
            &group,
            &[],
            &[],
            &[],
            &[sample_audit_log(Uuid::new_v4(), "probe_err_no_mirror")],
        )
        .await;
    assert!(err_probe.is_err());
    assert!(state
        .server_write_behind
        .get_pending_audit_logs()
        .await
        .unwrap()
        .is_empty());
    delayed_wb.fail_probe.store(false, Ordering::Release);

    // 2. Concurrent pop_flush_batch overlapping slow record_probe_write_behind does not duplicate
    let mut probe_rx = delayed_wb.probe_entered.subscribe();
    let wb_for_probe = Arc::clone(&state.write_behind);
    let group_clone = group.clone();
    let probe_task = tokio::spawn(async move {
        wb_for_probe
            .record_probe_write_behind(
                &group_clone,
                &[],
                &[],
                &[],
                &[sample_audit_log(Uuid::new_v4(), "probe_ok_serialized")],
            )
            .await
    });

    probe_rx.changed().await.unwrap();
    let flusher = Arc::clone(&state.flusher);
    let flush_task = tokio::spawn(async move { flusher.flush_now().await });

    probe_task.await.unwrap().unwrap();
    let flush_status = flush_task.await.unwrap().unwrap();
    assert_eq!(flush_status.audit_logs_flushed, 1);
    assert!(state
        .server_write_behind
        .get_pending_audit_logs()
        .await
        .unwrap()
        .is_empty());
    assert_eq!(repos.audit_logs.list_audit_logs(10).await.unwrap().len(), 1);

    // 3. Failing pop_flush_batch MUST NOT clear existing pending_audit_logs
    state
        .write_behind
        .push_audit_logs(&[sample_audit_log(Uuid::new_v4(), "kept_on_pop_err")])
        .await
        .unwrap();
    delayed_wb.fail_pop.store(true, Ordering::Release);
    assert!(state.write_behind.pop_flush_batch().await.is_err());
    let still_pending = state
        .server_write_behind
        .get_pending_audit_logs()
        .await
        .unwrap();
    assert_eq!(still_pending.len(), 1);
    assert_eq!(still_pending[0].event_type, "kept_on_pop_err");
}

#[tokio::test]
async fn g2_concurrent_patch_overlapping_probe_preserves_both_user_edits_and_probe_state() {
    use http::header::CONTENT_TYPE;
    use tokio::sync::Notify;
    use vsm_core::cache::TieredGroupCache;
    use vsm_core::constants::DEFAULT_REDIS_KEY_PREFIX;
    use vsm_core::pipeline::GroupProbePipeline;

    struct PausingProbeAdapter {
        entered: Arc<Notify>,
        release: Arc<Notify>,
    }

    #[async_trait]
    impl VendorAdapter for PausingProbeAdapter {
        fn vendor_slug(&self) -> &'static str {
            "cstserver"
        }

        async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
            Ok(Vec::new())
        }

        async fn fetch_group_raw(&self, _external_gid: &str) -> Result<RawFetchPayload, CoreError> {
            self.entered.notify_waiters();
            self.release.notified().await;
            Ok(RawFetchPayload {
                bytes: Bytes::from_static(b"<div>fresh-probe-v2</div>"),
                sha256_hex: "fresh-hash-v2".to_owned(),
                fetched_at: Utc::now(),
                status_code: 200,
            })
        }

        fn parse_group(
            &self,
            _external_gid: &str,
            _html_fragment: &str,
        ) -> Result<Vec<ParsedProduct>, CoreError> {
            Ok(vec![ParsedProduct {
                external_pid: "356".to_owned(),
                name: "CVM EPYC LACN2 X2".to_owned(),
                specs: vec!["2 Cpu".to_owned(), "2GB DDR4 RAM".to_owned()],
                stock_status: StockStatus::InStock,
                price_amount_cents: 599,
                price_currency: "USD".to_owned(),
                billing_cycle: "monthly".to_owned(),
                price_display: "$ 5.99  USD".to_owned(),
                order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
                store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
            }])
        }
    }

    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();
    let groups = repos.groups.list_groups(None).await.unwrap();
    let targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let target_356_id = targets.iter().find(|t| t.external_pid == "356").unwrap().id;

    let raw_wb = Arc::new(InMemoryWriteBehindStore::new());
    raw_wb.warmup_if_empty(&groups, &targets).await.unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        raw_wb,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(PausingProbeAdapter {
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    }));

    let pipeline = Arc::new(
        GroupProbePipeline::new(
            Arc::new(registry),
            Arc::new(TieredGroupCache::new(DEFAULT_REDIS_KEY_PREFIX, None)),
            Arc::clone(&repos.groups),
            Arc::clone(&repos.targets),
            Arc::clone(&repos.price_history),
            Arc::clone(&repos.stock_events),
            Arc::clone(&repos.promos),
            Arc::new(MonitorEventBus::default()),
        )
        .with_write_behind(Arc::clone(&state.write_behind)),
    );

    let pipe_clone = Arc::clone(&pipeline);
    let probe_task = tokio::spawn(async move { pipe_clone.execute("cstserver", "33").await });

    // Wait until GroupProbePipeline is mid-flight inside fetch_group_raw()
    entered.notified().await;

    // Concurrently PATCH all user-editable fields on target 356 while probe is in flight
    let app = build_router_with_state(state.clone());
    let patch_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/targets/{target_356_id}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "regionCode": "us-west-custom",
                        "chinaOptimized": false,
                        "routeTypes": ["as9929"],
                        "customTags": ["urgent"],
                        "priceAlertEnabled": false,
                        "targetPriceCents": 555,
                        "customOrderUrl": "https://example.com/custom-cart",
                        "storeUrl": "https://example.com/custom-store",
                        "enabled": false,
                        "restockCooldownSecs": 60,
                        "priceCooldownSecs": 120
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);

    // Release probe to complete state machine evaluation and record_probe_write_behind()
    release.notify_waiters();
    let outcome = probe_task.await.unwrap().unwrap();
    assert!(matches!(outcome, GroupProbeOutcome::Updated { .. }));

    // Both PG AND WriteBehindStore hot state MUST preserve ALL PATCH fields + fresh probe state!
    let hot_after = state
        .write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == target_356_id)
        .unwrap();
    assert_eq!(hot_after.stock_status, StockStatus::InStock);
    assert_eq!(hot_after.price_amount_cents, Some(599));
    assert_eq!(hot_after.region_code, "us-west-custom");
    assert!(!hot_after.china_optimized);
    assert_eq!(hot_after.route_types, vec![RouteType::As9929]);
    assert_eq!(hot_after.custom_tags, vec!["urgent"]);
    assert!(!hot_after.price_alert_enabled);
    assert_eq!(hot_after.target_price_cents, Some(555));
    assert_eq!(
        hot_after.custom_order_url.as_deref(),
        Some("https://example.com/custom-cart")
    );
    assert_eq!(hot_after.store_url, "https://example.com/custom-store");
    assert!(!hot_after.enabled);
    assert_eq!(hot_after.restock_cooldown_secs, 60);
    assert_eq!(hot_after.price_cooldown_secs, 120);

    let pg_after = repos
        .targets
        .get_target_by_id(target_356_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pg_after.target_price_cents, Some(555));
    assert_eq!(pg_after.custom_tags, vec!["urgent"]);
}

#[tokio::test]
async fn same_timestamp_pg_vs_pending_tiebreaker_sorts_pending_ahead_of_pg() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();
    let groups = repos.groups.list_groups(None).await.unwrap();
    let targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let target_356_id = targets.iter().find(|t| t.external_pid == "356").unwrap().id;

    let wb = Arc::new(InMemoryWriteBehindStore::new());
    wb.warmup_if_empty(&groups, &targets).await.unwrap();

    let same_ts = Utc::now();

    // PG rows (positive IDs 1, 2, ...)
    repos
        .price_history
        .append_price_history(NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 1000,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$10.00 USD".to_owned(),
            recorded_at: same_ts,
        })
        .await
        .unwrap();
    repos
        .stock_events
        .append_stock_event(NewStockEvent {
            target_id: target_356_id,
            from_status: StockStatus::Unknown,
            to_status: StockStatus::OutOfStock,
            reason: Some("pg_row".to_owned()),
            recorded_at: same_ts,
        })
        .await
        .unwrap();

    // Pending Redis rows (negative synthetic IDs) with the exact same timestamp
    wb.push_price_history(&[
        NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 900,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$9.00 USD".to_owned(),
            recorded_at: same_ts,
        },
        NewPriceHistoryEntry {
            target_id: target_356_id,
            price_amount_cents: 798,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$7.98 USD".to_owned(),
            recorded_at: same_ts,
        },
    ])
    .await
    .unwrap();
    wb.push_stock_events(&[
        NewStockEvent {
            target_id: target_356_id,
            from_status: StockStatus::OutOfStock,
            to_status: StockStatus::InStock,
            reason: Some("pending_older".to_owned()),
            recorded_at: same_ts,
        },
        NewStockEvent {
            target_id: target_356_id,
            from_status: StockStatus::InStock,
            to_status: StockStatus::OutOfStock,
            reason: Some("pending_newer".to_owned()),
            recorded_at: same_ts,
        },
    ])
    .await
    .unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        wb,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    let hist_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!("/api/v1/targets/{target_356_id}/history"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(hist_resp.status(), StatusCode::OK);
    let hist_json: serde_json::Value =
        serde_json::from_slice(&hist_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();

    let prices: Vec<i64> = hist_json["priceHistory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["priceAmountCents"].as_i64().unwrap())
        .collect();
    assert_eq!(prices, vec![798, 900, 1000]);

    let reasons: Vec<&str> = hist_json["stockEvents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["reason"].as_str().unwrap())
        .collect();
    assert_eq!(reasons, vec!["pending_newer", "pending_older", "pg_row"]);

    // With limit=2, older PG row must be truncated rather than newer pending rows
    let limited_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri(format!("/api/v1/targets/{target_356_id}/history?limit=2"))
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(limited_resp.status(), StatusCode::OK);
    let limited_json: serde_json::Value =
        serde_json::from_slice(&limited_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let limited_prices: Vec<i64> = limited_json["priceHistory"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["priceAmountCents"].as_i64().unwrap())
        .collect();
    assert_eq!(limited_prices, vec![798, 900]);
}

struct SlowDiscoveryAdapter {
    discovered: Vec<DiscoveredGroup>,
    entered: watch::Sender<bool>,
    delay: Duration,
}

#[async_trait]
impl VendorAdapter for SlowDiscoveryAdapter {
    fn vendor_slug(&self) -> &'static str {
        "cstserver"
    }

    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
        let _ = self.entered.send(true);
        tokio::time::sleep(self.delay).await;
        Ok(self.discovered.clone())
    }

    async fn fetch_group_raw(&self, _external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        Ok(RawFetchPayload {
            bytes: Bytes::from_static(b"<div>unused</div>"),
            sha256_hex: "unused".to_owned(),
            fetched_at: Utc::now(),
            status_code: 200,
        })
    }

    fn parse_group(
        &self,
        _external_gid: &str,
        _html_fragment: &str,
    ) -> Result<Vec<ParsedProduct>, CoreError> {
        Ok(Vec::new())
    }
}

struct NoopProber;

#[async_trait]
impl GroupProber for NoopProber {
    async fn probe_group(
        &self,
        _vendor_slug: &str,
        _external_gid: &str,
    ) -> Result<GroupProbeOutcome, CoreError> {
        Ok(GroupProbeOutcome::Unchanged)
    }
}

#[tokio::test]
async fn discovery_snapshots_hot_groups_after_http_discover_groups() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();

    let groups = repos.groups.list_groups(None).await.unwrap();
    let targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    wb.warmup_if_empty(&groups, &targets).await.unwrap();

    let (entered_tx, mut entered_rx) = watch::channel(false);
    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(SlowDiscoveryAdapter {
        discovered: vec![DiscoveredGroup {
            external_gid: "33".to_owned(),
            name: "LA CN2 Updated".to_owned(),
            icon_url: Some("https://cstserver.com/la-updated.svg".to_owned()),
            inferred_region: "us-lax".to_owned(),
            inferred_china_optimized: true,
            inferred_route_types: vec![RouteType::Cn2Gia],
        }],
        entered: entered_tx,
        delay: Duration::from_millis(80),
    }));

    let controller = Arc::new(SchedulerController::new(
        Arc::new(ServerConfig::default()),
        Arc::clone(&repos.groups),
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        Arc::new(registry),
        Arc::new(NoopProber),
        Arc::new(JitteredPollingStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(10),
            2,
        )),
        MonitorEventBus::default(),
    ));

    let ctrl_clone = Arc::clone(&controller);
    let discovery_task = tokio::spawn(async move { ctrl_clone.run_discovery_once().await });

    // Wait until discover_groups() HTTP call is in progress, then update hot probe state
    entered_rx.changed().await.unwrap();
    let mut g33_mid = groups
        .iter()
        .find(|g| g.external_gid == "33")
        .unwrap()
        .clone();
    let mid_probed_at = Utc::now();
    g33_mid.consecutive_failures = 4;
    g33_mid.last_error = Some("mid-discovery 503".to_owned());
    g33_mid.last_hash = Some("mid-discovery-hash".to_owned());
    g33_mid.last_probed_at = Some(mid_probed_at);
    wb.upsert_group_hot(&g33_mid).await.unwrap();

    let summary = discovery_task.await.unwrap().unwrap();
    assert_eq!(summary.groups_discovered, 1);

    // Hot probe state updated DURING discover_groups() must be preserved, not overwritten
    let hot_after = wb.list_groups_hot().await.unwrap();
    let g33_after = hot_after.iter().find(|g| g.external_gid == "33").unwrap();
    assert_eq!(g33_after.name, "LA CN2 Updated");
    assert_eq!(g33_after.consecutive_failures, 4);
    assert_eq!(g33_after.last_error.as_deref(), Some("mid-discovery 503"));
    assert_eq!(g33_after.last_hash.as_deref(), Some("mid-discovery-hash"));
    assert_eq!(g33_after.last_probed_at, Some(mid_probed_at));
}
