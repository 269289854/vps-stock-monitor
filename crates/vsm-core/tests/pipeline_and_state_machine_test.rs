mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;
use wiremock::matchers::{body_string_contains, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use vsm_core::adapter::cstserver::{build_http_client, CstServerConfig};
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::{InMemoryWriteBehindStore, TieredGroupCache};
use vsm_core::domain::{
    GroupHeartbeatUpdate, GroupProbeOutcome, MonitorGroup, MonitorTarget, NewAuditLogEntry,
    NewPriceHistoryEntry, NewStockEvent, PriceHistoryEntry, RouteType, StockEvent, StockStatus,
    TargetFilterQuery, UpdateTargetCmd, UpsertGroupCmd, UpsertTargetCmd,
};
use vsm_core::error::CoreError;
use vsm_core::events::{AuditObserver, MonitorEventBus, MonitorObserver};
use vsm_core::pipeline::{GroupProbePipeline, PipelineConfig};
use vsm_core::traits::{
    AuditLogRepository, GroupCache, GroupRepository, PriceHistoryRepository, StockEventRepository,
    TargetRepository, WriteBehindStore,
};

use common::{
    cstserver_group_fragment, InMemoryAuditLogRepo, InMemoryGroupRepo, InMemoryPriceHistoryRepo,
    InMemoryPromoRepo, InMemoryStockEventRepo, InMemoryTargetRepo,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Spy repository wrappers counting every PG write attempt so tests prove
/// `GroupProbePipeline::execute()` performs ZERO direct PG writes on the hot path.
struct SpyGroupRepo {
    inner: InMemoryGroupRepo,
    writes: Arc<AtomicUsize>,
}

#[async_trait]
impl GroupRepository for SpyGroupRepo {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError> {
        self.inner.list_groups(vendor_slug).await
    }

    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError> {
        self.inner.get_group_by_id(id).await
    }

    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError> {
        self.inner
            .get_group_by_vendor_gid(vendor_slug, external_gid)
            .await
    }

    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.upsert_group(cmd).await
    }

    async fn update_group_probe_state(
        &self,
        group_id: Uuid,
        last_hash: Option<&str>,
        last_probed_at: DateTime<Utc>,
        consecutive_failures: i32,
        last_error: Option<&str>,
    ) -> Result<(), CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner
            .update_group_probe_state(
                group_id,
                last_hash,
                last_probed_at,
                consecutive_failures,
                last_error,
            )
            .await
    }

    async fn batch_checkpoint_heartbeats(
        &self,
        updates: &[GroupHeartbeatUpdate],
    ) -> Result<u64, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.batch_checkpoint_heartbeats(updates).await
    }
}

struct SpyTargetRepo {
    inner: InMemoryTargetRepo,
    writes: Arc<AtomicUsize>,
}

#[async_trait]
impl TargetRepository for SpyTargetRepo {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        self.inner.list_targets(filter).await
    }

    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError> {
        self.inner.list_targets_in_group(group_id).await
    }

    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        self.inner.get_target_by_id(id).await
    }

    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.upsert_target(cmd).await
    }

    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.save_target_state(target).await
    }

    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.update_target_user_fields(id, cmd).await
    }
}

struct SpyPriceHistoryRepo {
    inner: InMemoryPriceHistoryRepo,
    writes: Arc<AtomicUsize>,
}

#[async_trait]
impl PriceHistoryRepository for SpyPriceHistoryRepo {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.append_price_history(entry).await
    }

    async fn list_price_history(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<PriceHistoryEntry>, CoreError> {
        self.inner.list_price_history(target_id, limit).await
    }
}

struct SpyStockEventRepo {
    inner: InMemoryStockEventRepo,
    writes: Arc<AtomicUsize>,
}

#[async_trait]
impl StockEventRepository for SpyStockEventRepo {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.append_stock_event(event).await
    }

    async fn list_stock_events(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StockEvent>, CoreError> {
        self.inner.list_stock_events(target_id, limit).await
    }
}

struct SpyAuditLogRepo {
    inner: InMemoryAuditLogRepo,
    writes: Arc<AtomicUsize>,
}

#[async_trait]
impl AuditLogRepository for SpyAuditLogRepo {
    async fn append_audit_log(
        &self,
        entry: NewAuditLogEntry,
    ) -> Result<vsm_core::domain::AuditLogEntry, CoreError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.append_audit_log(entry).await
    }

    async fn list_audit_logs(
        &self,
        limit: usize,
    ) -> Result<Vec<vsm_core::domain::AuditLogEntry>, CoreError> {
        self.inner.list_audit_logs(limit).await
    }
}

#[tokio::test]
async fn pipeline_hot_path_performs_zero_pg_writes_and_buffers_in_write_behind() -> TestResult {
    let server = MockServer::start().await;
    let fragment_initial = cstserver_group_fragment("33").ok_or("missing gid 33 fixture")?;
    let fragment_restocked = fragment_initial.replace(
        r##"<a class="btn btn-warning btn-disabled" target="_blank" href="#">Out of Stock</a>"##,
        r##"<a class="btn btn-success" target="_blank" href="cart.php?a=add&pid=356&mode=console">Order now</a>"##,
    );

    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment_initial.clone()))
        .up_to_n_times(2)
        .mount(&server)
        .await;

    let client = build_http_client(Duration::from_secs(5))?;
    let registry = Arc::new(VendorRegistry::with_cstserver(
        client,
        CstServerConfig {
            base_url: server.uri(),
            ..CstServerConfig::default()
        },
    ));
    let cache = Arc::new(TieredGroupCache::new("vsm:v1:", None));
    let write_behind = Arc::new(InMemoryWriteBehindStore::new());

    let group_writes = Arc::new(AtomicUsize::new(0));
    let target_writes = Arc::new(AtomicUsize::new(0));
    let price_writes = Arc::new(AtomicUsize::new(0));
    let stock_writes = Arc::new(AtomicUsize::new(0));
    let audit_writes = Arc::new(AtomicUsize::new(0));

    let raw_groups = InMemoryGroupRepo::default();
    let seeded_group = raw_groups
        .upsert_group(UpsertGroupCmd {
            vendor_slug: "cstserver".to_owned(),
            external_gid: "33".to_owned(),
            name: "Los Angeles Cloud Server (China Premium CN2)".to_owned(),
            icon_url: None,
            region_code: "us-lax".to_owned(),
            china_optimized: true,
            route_types: vec![RouteType::ChinaPremiumCn2, RouteType::Cn2Gia],
            poll_interval_secs: 60,
        })
        .await?;

    let group_repo = Arc::new(SpyGroupRepo {
        inner: raw_groups,
        writes: Arc::clone(&group_writes),
    });
    let target_repo = Arc::new(SpyTargetRepo {
        inner: InMemoryTargetRepo::default(),
        writes: Arc::clone(&target_writes),
    });
    let price_repo = Arc::new(SpyPriceHistoryRepo {
        inner: InMemoryPriceHistoryRepo::default(),
        writes: Arc::clone(&price_writes),
    });
    let stock_repo = Arc::new(SpyStockEventRepo {
        inner: InMemoryStockEventRepo::default(),
        writes: Arc::clone(&stock_writes),
    });
    let audit_repo = Arc::new(SpyAuditLogRepo {
        inner: InMemoryAuditLogRepo::default(),
        writes: Arc::clone(&audit_writes),
    });
    let promo_repo = Arc::new(InMemoryPromoRepo::default());
    let event_bus = Arc::new(MonitorEventBus::new(64));
    let mut rx = event_bus.subscribe();

    let pipeline = GroupProbePipeline::new(
        registry,
        Arc::clone(&cache) as Arc<dyn GroupCache>,
        group_repo,
        target_repo,
        price_repo,
        stock_repo,
        promo_repo,
        event_bus,
    )
    .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>)
    .with_config(PipelineConfig {
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        circuit_failure_threshold: 2,
        circuit_open_duration: Duration::from_secs(10),
        ..PipelineConfig::default()
    });

    // 1. Cold start probe: parses 3 plans, buffers in Write-Behind, 0 PG writes!
    let outcome1 = pipeline.execute("cstserver", "33").await?;
    assert_eq!(
        outcome1,
        GroupProbeOutcome::Updated {
            parsed_count: 3,
            transitions: 6, // 3 stock events + 3 initial price history entries
        }
    );
    assert_eq!(group_writes.load(Ordering::SeqCst), 0);
    assert_eq!(target_writes.load(Ordering::SeqCst), 0);
    assert_eq!(price_writes.load(Ordering::SeqCst), 0);
    assert_eq!(stock_writes.load(Ordering::SeqCst), 0);
    assert_eq!(audit_writes.load(Ordering::SeqCst), 0);

    // Hot reads immediately reflect parsed targets even before PG flush.
    let hot_targets = write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?;
    assert_eq!(hot_targets.len(), 3);
    let pid356 = hot_targets
        .iter()
        .find(|t| t.external_pid == "356")
        .ok_or("pid 356 missing in hot store")?;
    assert_eq!(pid356.stock_status, StockStatus::OutOfStock);
    assert_eq!(pid356.price_amount_cents, Some(798));
    assert!(!pid356.restock_alert_enabled);
    assert!(!pid356.price_alert_enabled);

    // 2. Second probe with identical SHA-256 hits fast path -> Unchanged + Heartbeat + 0 PG writes!
    let outcome2 = pipeline.execute("cstserver", "33").await?;
    assert_eq!(outcome2, GroupProbeOutcome::Unchanged);
    assert_eq!(group_writes.load(Ordering::SeqCst), 0);

    // Enable restock alert on pid=356 before restock simulation.
    let mut armed_pid356 = pid356.clone();
    armed_pid356.restock_alert_enabled = true;
    write_behind
        .patch_target_user_fields_hot(&armed_pid356)
        .await?;

    // 3. Restock simulation -> OutOfStock -> InStock emits StockChanged(should_alert=true) immediately.
    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment_restocked))
        .mount(&server)
        .await;

    let outcome3 = pipeline.execute("cstserver", "33").await?;
    assert_eq!(
        outcome3,
        GroupProbeOutcome::Updated {
            parsed_count: 3,
            transitions: 1,
        }
    );

    let audit_obs = AuditObserver::new(audit_repo)
        .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>);

    let mut saw_restock_alert_event = false;
    while let Ok(ev) = rx.try_recv() {
        audit_obs.on_event(&ev).await?;
        if ev.kind == vsm_core::domain::MonitorEventKind::StockChanged
            && ev.payload.get("shouldAlert").and_then(|v| v.as_bool()) == Some(true)
        {
            saw_restock_alert_event = true;
        }
    }
    assert!(saw_restock_alert_event);

    // 4. Pop flush batch atomically deduplicates dirty group & targets.
    let batch = write_behind.pop_flush_batch().await?;
    assert_eq!(batch.groups.len(), 1);
    assert_eq!(batch.groups[0].id, seeded_group.id);
    assert_eq!(batch.targets.len(), 3);
    assert_eq!(batch.stock_events.len(), 4);
    assert_eq!(batch.price_history.len(), 3);
    assert!(!batch.audit_logs.is_empty());

    // Subsequent pop is empty.
    assert!(write_behind.pop_flush_batch().await?.is_empty());

    // Confirm ZERO PG writes occurred across the entire lifecycle.
    assert_eq!(group_writes.load(Ordering::SeqCst), 0);
    assert_eq!(target_writes.load(Ordering::SeqCst), 0);
    assert_eq!(price_writes.load(Ordering::SeqCst), 0);
    assert_eq!(stock_writes.load(Ordering::SeqCst), 0);
    assert_eq!(audit_writes.load(Ordering::SeqCst), 0);

    Ok(())
}

#[tokio::test]
async fn pipeline_singleflight_and_persistent_circuit_breaker_and_fault_write_behind() -> TestResult
{
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let client = build_http_client(Duration::from_secs(5))?;
    let registry = Arc::new(VendorRegistry::with_cstserver(
        client,
        CstServerConfig {
            base_url: server.uri(),
            ..CstServerConfig::default()
        },
    ));
    let cache = Arc::new(TieredGroupCache::new("vsm:v1:", None));
    let write_behind = Arc::new(InMemoryWriteBehindStore::new());

    let raw_groups = InMemoryGroupRepo::default();
    let _ = raw_groups
        .upsert_group(UpsertGroupCmd {
            vendor_slug: "cstserver".to_owned(),
            external_gid: "33".to_owned(),
            name: "Group 33".to_owned(),
            icon_url: None,
            region_code: "us-lax".to_owned(),
            china_optimized: true,
            route_types: vec![RouteType::Cn2Gia],
            poll_interval_secs: 60,
        })
        .await?;

    let pipeline = GroupProbePipeline::new(
        registry,
        Arc::clone(&cache) as Arc<dyn GroupCache>,
        Arc::new(raw_groups),
        Arc::new(InMemoryTargetRepo::default()),
        Arc::new(InMemoryPriceHistoryRepo::default()),
        Arc::new(InMemoryStockEventRepo::default()),
        Arc::new(InMemoryPromoRepo::default()),
        Arc::new(MonitorEventBus::new(32)),
    )
    .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>)
    .with_config(PipelineConfig {
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        circuit_failure_threshold: 2,
        circuit_open_duration: Duration::from_secs(30),
        ..PipelineConfig::default()
    });

    // Hold singleflight lock externally -> execute returns Unchanged without calling upstream.
    assert!(
        cache
            .acquire_singleflight_lock("singleflight:cstserver:33", Duration::from_secs(5))
            .await?
    );
    assert_eq!(
        pipeline.execute("cstserver", "33").await?,
        GroupProbeOutcome::Unchanged
    );
    cache
        .release_singleflight_lock("singleflight:cstserver:33")
        .await?;

    // Two upstream failures trip the persistent per-vendor circuit breaker.
    let f1 = pipeline.execute("cstserver", "33").await?;
    assert!(matches!(
        f1,
        GroupProbeOutcome::Failed {
            consecutive_failures: 1,
            ..
        }
    ));
    let f2 = pipeline.execute("cstserver", "33").await?;
    assert!(matches!(
        f2,
        GroupProbeOutcome::Failed {
            consecutive_failures: 2,
            ..
        }
    ));

    // Third call is short-circuited by the persistent circuit breaker across execute() calls.
    let f3 = pipeline.execute("cstserver", "33").await?;
    match f3 {
        GroupProbeOutcome::Failed {
            consecutive_failures,
            error,
        } => {
            assert_eq!(consecutive_failures, 3);
            assert!(error.contains("circuit breaker open"));
        }
        other => return Err(format!("expected Failed outcome, got {other:?}").into()),
    }

    // Verify failure state is buffered in Write-Behind.
    let hot_groups = write_behind.list_groups_hot().await?;
    assert_eq!(hot_groups.len(), 1);
    assert_eq!(hot_groups[0].consecutive_failures, 3);

    Ok(())
}

#[tokio::test]
async fn g8_pipeline_respects_custom_fault_alert_threshold_cooldowns_and_http_proxy() -> TestResult
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use vsm_core::adapter::cstserver::build_http_client_with_proxy;
    use vsm_core::domain::MonitorEventKind;

    // 1. Verify custom fault_alert_threshold=2 and custom restock/price cooldowns in PipelineConfig
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(3)
        .mount(&server)
        .await;

    let fragment = cstserver_group_fragment("33").ok_or("missing gid 33 fixture")?;
    Mock::given(method("POST"))
        .and(path("/store.php"))
        .and(query_param("action", "products"))
        .and(body_string_contains("gid=33"))
        .respond_with(ResponseTemplate::new(200).set_body_string(fragment))
        .mount(&server)
        .await;

    let client = build_http_client(Duration::from_secs(5))?;
    let registry = Arc::new(VendorRegistry::with_cstserver(
        client,
        CstServerConfig {
            base_url: server.uri(),
            ..CstServerConfig::default()
        },
    ));
    let cache = Arc::new(TieredGroupCache::new("vsm:v1:", None));
    let write_behind = Arc::new(InMemoryWriteBehindStore::new());
    let raw_groups = InMemoryGroupRepo::default();
    let _ = raw_groups
        .upsert_group(UpsertGroupCmd {
            vendor_slug: "cstserver".to_owned(),
            external_gid: "33".to_owned(),
            name: "Group 33".to_owned(),
            icon_url: None,
            region_code: "us-lax".to_owned(),
            china_optimized: true,
            route_types: vec![RouteType::Cn2Gia],
            poll_interval_secs: 60,
        })
        .await?;
    let event_bus = Arc::new(MonitorEventBus::new(32));
    let mut rx = event_bus.subscribe();

    let pipeline = GroupProbePipeline::new(
        registry,
        Arc::clone(&cache) as Arc<dyn GroupCache>,
        Arc::new(raw_groups),
        Arc::new(InMemoryTargetRepo::default()),
        Arc::new(InMemoryPriceHistoryRepo::default()),
        Arc::new(InMemoryStockEventRepo::default()),
        Arc::new(InMemoryPromoRepo::default()),
        event_bus,
    )
    .with_write_behind(Arc::clone(&write_behind) as Arc<dyn WriteBehindStore>)
    .with_config(PipelineConfig {
        max_retries: 0,
        retry_base_delay: Duration::from_millis(1),
        circuit_failure_threshold: 10,
        fault_alert_threshold: 2,
        default_restock_cooldown_secs: 123,
        default_price_cooldown_secs: 456,
        ..PipelineConfig::default()
    });

    let _ = pipeline.execute("cstserver", "33").await?;
    let _ = pipeline.execute("cstserver", "33").await?;
    let _ = pipeline.execute("cstserver", "33").await?;

    let mut failed_alerts = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        if ev.kind == MonitorEventKind::ProbeFailed {
            let should = ev
                .payload
                .get("shouldAlert")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let streak = ev
                .payload
                .get("consecutiveFailures")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            failed_alerts.push((streak, should));
        }
    }
    assert_eq!(failed_alerts, vec![(1, false), (2, true), (3, false)]);

    // Recovery probe discovers new targets with configured cooldown defaults (123 / 456)
    let _ = pipeline.execute("cstserver", "33").await?;
    let targets = write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?;
    assert!(!targets.is_empty());
    assert!(targets.iter().all(|t| t.restock_cooldown_secs == 123));
    assert!(targets.iter().all(|t| t.price_cooldown_secs == 456));

    // 2. Verify OUTBOUND_PROXY_URL routes traffic through the configured proxy
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await?;
    let proxy_port = proxy_listener.local_addr()?.port();
    let seen_request = Arc::new(tokio::sync::Mutex::new(String::new()));
    let seen_clone = Arc::clone(&seen_request);

    tokio::spawn(async move {
        if let Ok((mut stream, _)) = proxy_listener.accept().await {
            let mut buf = vec![0u8; 2048];
            if let Ok(n) = stream.read(&mut buf).await {
                *seen_clone.lock().await = String::from_utf8_lossy(&buf[..n]).into_owned();
                let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok";
                let _ = stream.write_all(resp).await;
            }
        }
    });

    let proxied = build_http_client_with_proxy(
        Duration::from_secs(5),
        Some(&format!("http://127.0.0.1:{proxy_port}")),
    )?;
    let resp = proxied
        .get("http://proxy-target.example.test/ping")
        .send()
        .await?;
    assert_eq!(resp.status(), reqwest::StatusCode::OK);
    assert_eq!(resp.text().await?, "ok");
    let captured = seen_request.lock().await.clone();
    assert!(captured.contains("proxy-target.example.test"));

    Ok(())
}
