#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use bytes::Bytes;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use tokio::sync::Mutex;
use tower::ServiceExt;
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::TieredGroupCache;
use vsm_core::constants::DEFAULT_REDIS_KEY_PREFIX;
use vsm_core::domain::{
    DiscoveredGroup, GroupProbeOutcome, ParsedProduct, RawFetchPayload, RouteType, StockStatus,
    TargetFilterQuery, WriteBehindBatch,
};
use vsm_core::error::CoreError;
use vsm_core::events::MonitorEventBus;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::pipeline::GroupProbePipeline;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::VendorAdapter;
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::build_router_with_state;
use vsm_server::config::ServerConfig;
use vsm_server::flusher::BatchFlushSink;
use vsm_server::repo::pg::PgFlushOutcome;
use vsm_server::repo::seed::seed_cstserver_catalog;
use vsm_server::scheduler::{GroupProber, SchedulerController};
use vsm_server::state::SchedulerTrigger;

use common::{build_test_app_state, with_loopback_connect_info, CountingRepositoryStore};

struct MockVendorAdapter {
    fragment: String,
    discovered: Vec<DiscoveredGroup>,
}

#[async_trait]
impl VendorAdapter for MockVendorAdapter {
    fn vendor_slug(&self) -> &'static str {
        "cstserver"
    }

    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
        Ok(self.discovered.clone())
    }

    async fn fetch_group_raw(&self, _external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        Ok(RawFetchPayload {
            bytes: Bytes::from(self.fragment.clone()),
            sha256_hex: "abc123".to_owned(),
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
            price_amount_cents: 798,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$ 7.98  USD".to_owned(),
            order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
            store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
        }])
    }
}

#[derive(Default)]
struct ControllableFlushSink {
    fail_next: AtomicBool,
    calls: AtomicUsize,
    flushed_batches: Mutex<Vec<WriteBehindBatch>>,
}

#[async_trait]
impl BatchFlushSink for ControllableFlushSink {
    async fn flush_batch(&self, batch: &WriteBehindBatch) -> Result<PgFlushOutcome, CoreError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.fail_next.load(Ordering::Relaxed) {
            return Err(CoreError::Database("simulated PG outage".to_owned()));
        }
        self.flushed_batches.lock().await.push(batch.clone());
        Ok(PgFlushOutcome {
            groups_flushed: batch.groups.len(),
            targets_flushed: batch.targets.len(),
            stock_events_flushed: batch.stock_events.len(),
            price_history_flushed: batch.price_history.len(),
            audit_logs_flushed: batch.audit_logs.len(),
        })
    }
}

struct ConcurrencyTrackingProber {
    inflight: AtomicUsize,
    max_observed: AtomicUsize,
}

impl ConcurrencyTrackingProber {
    fn new() -> Self {
        Self {
            inflight: AtomicUsize::new(0),
            max_observed: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl GroupProber for ConcurrencyTrackingProber {
    async fn probe_group(
        &self,
        _vendor_slug: &str,
        _external_gid: &str,
    ) -> Result<GroupProbeOutcome, CoreError> {
        let cur = self.inflight.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.max_observed.fetch_max(cur, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(25)).await;
        self.inflight.fetch_sub(1, Ordering::SeqCst);
        Ok(GroupProbeOutcome::Unchanged)
    }
}

#[tokio::test]
async fn probe_hot_path_does_zero_pg_writes_and_flush_now_supports_dedup_and_fire_and_drop() {
    let (spy, counters) = CountingRepositoryStore::new();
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

    // Reset counters after cold-start seed
    let group_writes_before = counters.group_writes.load(Ordering::Relaxed);
    let target_writes_before = counters.target_writes.load(Ordering::Relaxed);
    let price_writes_before = counters.price_history_writes.load(Ordering::Relaxed);
    let stock_writes_before = counters.stock_event_writes.load(Ordering::Relaxed);
    let audit_writes_before = counters.audit_log_writes.load(Ordering::Relaxed);

    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(MockVendorAdapter {
        fragment: "<div>mock</div>".to_owned(),
        discovered: Vec::new(),
    }));
    let registry = Arc::new(registry);

    let pipeline = GroupProbePipeline::new(
        Arc::clone(&registry),
        Arc::new(TieredGroupCache::new(DEFAULT_REDIS_KEY_PREFIX, None)),
        Arc::clone(&repos.groups),
        Arc::clone(&repos.targets),
        Arc::clone(&repos.price_history),
        Arc::clone(&repos.stock_events),
        Arc::clone(&repos.promos),
        Arc::new(MonitorEventBus::default()),
    )
    .with_write_behind(Arc::clone(&wb) as Arc<dyn WriteBehindStore>);

    // Run probe twice on gid=33 -> second run hits SHA-256 unchanged fast path;
    // both runs MUST perform 0 PG writes!
    let first_outcome = pipeline.execute("cstserver", "33").await.unwrap();
    assert!(matches!(first_outcome, GroupProbeOutcome::Updated { .. }));
    let second_outcome = pipeline.execute("cstserver", "33").await.unwrap();
    assert_eq!(second_outcome, GroupProbeOutcome::Unchanged);

    assert_eq!(
        counters.group_writes.load(Ordering::Relaxed),
        group_writes_before
    );
    assert_eq!(
        counters.target_writes.load(Ordering::Relaxed),
        target_writes_before
    );
    assert_eq!(
        counters.price_history_writes.load(Ordering::Relaxed),
        price_writes_before
    );
    assert_eq!(
        counters.stock_event_writes.load(Ordering::Relaxed),
        stock_writes_before
    );
    assert_eq!(
        counters.audit_log_writes.load(Ordering::Relaxed),
        audit_writes_before
    );

    // Attach controllable sink to test flush-now deduplication and fire-and-drop
    let sink = Arc::new(ControllableFlushSink::default());
    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        Some(Arc::clone(&sink) as Arc<dyn BatchFlushSink>),
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    // 1. POST /api/v1/admin/flush-now deduplicates dirty group (1) and flushes buffered changes
    let flush_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/admin/flush-now")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(flush_resp.status(), StatusCode::OK);
    let flush_json: serde_json::Value =
        serde_json::from_slice(&flush_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(flush_json["lastFlushStatus"], "ok");
    assert_eq!(flush_json["groupsFlushed"], 1);
    assert!(flush_json["targetsFlushed"].as_u64().unwrap() >= 1);
    assert_eq!(sink.calls.load(Ordering::Relaxed), 1);

    // 2. Empty flush triggers 0 PG flush sink calls
    let empty_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/admin/flush-now")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(empty_resp.status(), StatusCode::OK);
    let empty_json: serde_json::Value =
        serde_json::from_slice(&empty_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(empty_json["lastFlushStatus"], "empty");
    assert_eq!(sink.calls.load(Ordering::Relaxed), 1);

    // 3. Fire-and-Drop on PG failure: buffer new dirty data, simulate PG failure -> batch discarded!
    let target_356 = targets.iter().find(|t| t.external_pid == "356").unwrap();
    wb.upsert_target_hot(target_356).await.unwrap();
    sink.fail_next.store(true, Ordering::Relaxed);

    let failed_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/admin/flush-now")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(failed_resp.status(), StatusCode::OK);
    let failed_json: serde_json::Value =
        serde_json::from_slice(&failed_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(failed_json["lastFlushStatus"], "failed");
    assert!(failed_json["errorMessage"]
        .as_str()
        .unwrap()
        .contains("simulated PG outage"));

    // Verify /health exposes failed flush status (still 0 PG queries)
    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let health_json: serde_json::Value =
        serde_json::from_slice(&health_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(health_json["lastFlushStatus"], "failed");

    // Recover PG and flush again: popped failed batch MUST have been discarded (now empty!)
    sink.fail_next.store(false, Ordering::Relaxed);
    let after_drop_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::POST)
                .uri("/api/v1/admin/flush-now")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    let after_drop_json: serde_json::Value = serde_json::from_slice(
        &after_drop_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(after_drop_json["lastFlushStatus"], "empty");
}

#[tokio::test]
async fn scheduler_enforces_concurrency_2_and_discovery_syncs_pg_and_hot_state() {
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

    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(MockVendorAdapter {
        fragment: String::new(),
        discovered: vec![DiscoveredGroup {
            external_gid: "99".to_owned(),
            name: "Singapore Cloud Server".to_owned(),
            icon_url: Some("https://cstserver.com/sg.svg".to_owned()),
            inferred_region: "sg-sin".to_owned(),
            inferred_china_optimized: false,
            inferred_route_types: vec![RouteType::Standard],
        }],
    }));

    let prober = Arc::new(ConcurrencyTrackingProber::new());
    let controller = SchedulerController::new(
        Arc::new(ServerConfig::default()),
        Arc::clone(&repos.groups),
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        Arc::new(registry),
        Arc::clone(&prober) as Arc<dyn GroupProber>,
        Arc::new(JitteredPollingStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(10),
            2,
        )),
        MonitorEventBus::default(),
    );

    let probe_summary = controller.trigger_probe(None).await.unwrap();
    assert_eq!(probe_summary.probed_groups, 7);
    assert_eq!(probe_summary.unchanged_groups, 7);
    assert!(
        prober.max_observed.load(Ordering::SeqCst) <= 2,
        "observed concurrency {} exceeded cap 2",
        prober.max_observed.load(Ordering::SeqCst)
    );
    assert_eq!(prober.max_observed.load(Ordering::SeqCst), 2);

    let disc = controller.trigger_discovery().await.unwrap();
    assert_eq!(disc.vendors_scanned, 1);
    assert_eq!(disc.groups_discovered, 1);

    let hot_groups = wb.list_groups_hot().await.unwrap();
    assert!(hot_groups.iter().any(|g| g.external_gid == "99"));
    assert!(repos
        .groups
        .get_group_by_vendor_gid("cstserver", "99")
        .await
        .unwrap()
        .is_some());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn g1_probe_single_group_propagates_outcomes_errors_and_cancellation_without_lost_wakeups() {
    use tokio::sync::Notify;
    use vsm_core::domain::MonitorGroup;
    use vsm_server::repo::seed::seed_cstserver_catalog_with_options;

    #[derive(Clone)]
    enum Mode {
        ErrUpstream,
        OutcomeFailed,
        OutcomeUpdated,
        WaitAndSucceed,
    }

    struct ProgrammableProber {
        mode: Mutex<Mode>,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl GroupProber for ProgrammableProber {
        async fn probe_group(
            &self,
            _vendor_slug: &str,
            _external_gid: &str,
        ) -> Result<GroupProbeOutcome, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let mode = self.mode.lock().await.clone();
            match mode {
                Mode::ErrUpstream => {
                    self.entered.notify_one();
                    self.release.notified().await;
                    Err(CoreError::Upstream("simulated 503 failure".to_owned()))
                }
                Mode::OutcomeFailed => {
                    self.entered.notify_one();
                    self.release.notified().await;
                    Ok(GroupProbeOutcome::Failed {
                        consecutive_failures: 3,
                        error: "simulated 502".to_owned(),
                    })
                }
                Mode::OutcomeUpdated => {
                    self.entered.notify_one();
                    self.release.notified().await;
                    Ok(GroupProbeOutcome::Updated {
                        parsed_count: 5,
                        transitions: 2,
                    })
                }
                Mode::WaitAndSucceed => {
                    self.entered.notify_one();
                    self.release.notified().await;
                    Ok(GroupProbeOutcome::Updated {
                        parsed_count: 1,
                        transitions: 1,
                    })
                }
            }
        }
    }

    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    // Also verify G8 seed_cstserver_catalog_with_options applies custom poll/cooldowns
    seed_cstserver_catalog_with_options(
        repos.groups.as_ref(),
        repos.targets.as_ref(),
        45,
        123,
        456,
    )
    .await
    .unwrap();
    let seeded_groups = repos.groups.list_groups(None).await.unwrap();
    assert!(seeded_groups.iter().all(|g| g.poll_interval_secs == 45));
    let seeded_targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    assert!(seeded_targets
        .iter()
        .all(|t| t.restock_cooldown_secs == 123 && t.price_cooldown_secs == 456));

    let group: MonitorGroup = seeded_groups[0].clone();
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let prober = Arc::new(ProgrammableProber {
        mode: Mutex::new(Mode::ErrUpstream),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        calls: AtomicUsize::new(0),
    });

    let controller = Arc::new(SchedulerController::new(
        Arc::new(ServerConfig::default()),
        Arc::clone(&repos.groups),
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        Arc::new(VendorRegistry::new()),
        Arc::clone(&prober) as Arc<dyn GroupProber>,
        Arc::new(JitteredPollingStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(10),
            2,
        )),
        MonitorEventBus::default(),
    ));

    // 1. Leader Err(CoreError::Upstream) must propagate to coalesced waiter
    {
        let c1 = Arc::clone(&controller);
        let c2 = Arc::clone(&controller);
        let g1 = group.clone();
        let g2 = group.clone();
        let leader = tokio::spawn(async move { c1.probe_single_group(&g1).await });
        entered.notified().await;
        let waiter = tokio::spawn(async move { c2.probe_single_group(&g2).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        release.notify_one();
        let r1 = leader.await.unwrap();
        let r2 = waiter.await.unwrap();
        assert!(matches!(r1, Err(CoreError::Upstream(ref m)) if m.contains("503")));
        assert!(matches!(r2, Err(CoreError::Upstream(ref m)) if m.contains("503")));
        assert_eq!(prober.calls.load(Ordering::SeqCst), 1);
    }

    // 2. Leader Ok(Failed) must propagate to coalesced waiter
    *prober.mode.lock().await = Mode::OutcomeFailed;
    {
        let c1 = Arc::clone(&controller);
        let c2 = Arc::clone(&controller);
        let g1 = group.clone();
        let g2 = group.clone();
        let leader = tokio::spawn(async move { c1.probe_single_group(&g1).await });
        entered.notified().await;
        let waiter = tokio::spawn(async move { c2.probe_single_group(&g2).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        release.notify_one();
        let r1 = leader.await.unwrap().unwrap();
        let r2 = waiter.await.unwrap().unwrap();
        assert_eq!(r1, r2);
        assert!(matches!(
            r2,
            GroupProbeOutcome::Failed {
                consecutive_failures: 3,
                ..
            }
        ));
        assert_eq!(prober.calls.load(Ordering::SeqCst), 2);
    }

    // 3. Leader Ok(Updated) must propagate to coalesced waiter
    *prober.mode.lock().await = Mode::OutcomeUpdated;
    {
        let c1 = Arc::clone(&controller);
        let c2 = Arc::clone(&controller);
        let g1 = group.clone();
        let g2 = group.clone();
        let leader = tokio::spawn(async move { c1.probe_single_group(&g1).await });
        entered.notified().await;
        let waiter = tokio::spawn(async move { c2.probe_single_group(&g2).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        release.notify_one();
        let r1 = leader.await.unwrap().unwrap();
        let r2 = waiter.await.unwrap().unwrap();
        assert_eq!(
            r1,
            GroupProbeOutcome::Updated {
                parsed_count: 5,
                transitions: 2
            }
        );
        assert_eq!(r1, r2);
        assert_eq!(prober.calls.load(Ordering::SeqCst), 3);
    }

    // 4. Leader aborted/dropped mid-probe wakes waiter with Err and cleans inflight_single map
    *prober.mode.lock().await = Mode::WaitAndSucceed;
    {
        let c1 = Arc::clone(&controller);
        let c2 = Arc::clone(&controller);
        let g1 = group.clone();
        let g2 = group.clone();
        let leader = tokio::spawn(async move { c1.probe_single_group(&g1).await });
        entered.notified().await;
        let waiter = tokio::spawn(async move { c2.probe_single_group(&g2).await });
        tokio::time::sleep(Duration::from_millis(15)).await;
        leader.abort();
        let _ = leader.await;
        let r2 = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("waiter must not hang when leader is aborted")
            .unwrap();
        assert!(matches!(r2, Err(CoreError::Internal(_))));

        // Subsequent call must NOT be stuck on stale inflight entry
        let c3 = Arc::clone(&controller);
        let g3 = group.clone();
        let next_probe = tokio::spawn(async move { c3.probe_single_group(&g3).await });
        entered.notified().await;
        release.notify_one();
        let r3 = tokio::time::timeout(Duration::from_secs(1), next_probe)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            r3,
            GroupProbeOutcome::Updated {
                parsed_count: 1,
                transitions: 1
            }
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn g9_probe_single_group_stress_has_zero_same_group_overlaps() {
    use tokio::sync::Barrier;
    use vsm_core::domain::MonitorGroup;
    use vsm_server::repo::seed::seed_cstserver_catalog;

    struct StressOverlapProber {
        inflight: AtomicUsize,
        max_concurrent: AtomicUsize,
        overlaps: AtomicUsize,
        calls: AtomicUsize,
    }

    #[async_trait]
    impl GroupProber for StressOverlapProber {
        async fn probe_group(
            &self,
            _vendor_slug: &str,
            _external_gid: &str,
        ) -> Result<GroupProbeOutcome, CoreError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let cur = self.inflight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
            if cur > 1 {
                self.overlaps.fetch_add(1, Ordering::SeqCst);
            }
            tokio::task::yield_now().await;
            self.inflight.fetch_sub(1, Ordering::SeqCst);
            Ok(GroupProbeOutcome::Unchanged)
        }
    }

    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();
    let group: MonitorGroup = repos.groups.list_groups(None).await.unwrap().remove(0);

    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let prober = Arc::new(StressOverlapProber {
        inflight: AtomicUsize::new(0),
        max_concurrent: AtomicUsize::new(0),
        overlaps: AtomicUsize::new(0),
        calls: AtomicUsize::new(0),
    });

    let controller = Arc::new(SchedulerController::new(
        Arc::new(ServerConfig::default()),
        Arc::clone(&repos.groups),
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        Arc::new(VendorRegistry::new()),
        Arc::clone(&prober) as Arc<dyn GroupProber>,
        Arc::new(JitteredPollingStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(10),
            2,
        )),
        MonitorEventBus::default(),
    ));

    const TASKS: usize = 8;
    const ITERS_PER_TASK: usize = 1000;
    let barrier = Arc::new(Barrier::new(TASKS));
    let mut handles = Vec::with_capacity(TASKS);
    for _ in 0..TASKS {
        let ctrl = Arc::clone(&controller);
        let grp = group.clone();
        let b = Arc::clone(&barrier);
        handles.push(tokio::spawn(async move {
            b.wait().await;
            for _ in 0..ITERS_PER_TASK {
                let res = ctrl.probe_single_group(&grp).await;
                assert_eq!(res.unwrap(), GroupProbeOutcome::Unchanged);
            }
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    assert_eq!(
        prober.overlaps.load(Ordering::SeqCst),
        0,
        "concurrent same-group probe overlaps must be 0"
    );
    assert_eq!(prober.max_concurrent.load(Ordering::SeqCst), 1);
    assert!(prober.calls.load(Ordering::SeqCst) >= 1);
}
