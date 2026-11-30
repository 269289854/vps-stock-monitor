#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use http::header::{AUTHORIZATION, CONTENT_TYPE};
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use rsa::pkcs8::{EncodePrivateKey, LineEnding};
use rsa::traits::PublicKeyParts;
use rsa::RsaPrivateKey;
use serde::Serialize;
use tokio::sync::watch;
use tower::ServiceExt;
use uuid::Uuid;
use vsm_core::adapter::VendorRegistry;
use vsm_core::constants::CRYPTO_KEY_BYTE_LEN;
use vsm_core::domain::{
    AuthMode, DiscoveredGroup, FlushStatusRecord, GroupProbeOutcome, MonitorEventKind,
    MonitorGroup, MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent,
    ParsedProduct, RawFetchPayload, RouteType, StockStatus, TargetFilterQuery, UserRecord,
    WriteBehindBatch,
};
use vsm_core::error::CoreError;
use vsm_core::events::{AuditObserver, MonitorEvent, MonitorEventBus, MonitorObserver};
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::pipeline::GroupProbePipeline;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::{AuditLogRepository, VendorAdapter};
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::build_router_with_state;
use vsm_server::config::ServerConfig;
use vsm_server::flusher::{BatchFlushSink, PgWriteBehindFlusher};
use vsm_server::repo::pg::PgFlushOutcome;
use vsm_server::repo::seed::seed_cstserver_catalog;
use vsm_server::repo::Repositories;
use vsm_server::scheduler::{spawn_scheduler_tasks, GroupProber, SchedulerController};

use common::{build_test_app_state, with_loopback_connect_info, CountingRepositoryStore};

#[derive(Clone, Serialize)]
struct TestOidcClaims {
    sub: String,
    iss: String,
    aud: String,
    exp: usize,
    nbf: usize,
    email: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    email_verified: Option<bool>,
    name: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    is_superuser: Option<bool>,
}

fn build_rsa_keypair_and_jwk(kid: &str) -> (EncodingKey, serde_json::Value) {
    let mut rng = rand::thread_rng();
    let private_key = RsaPrivateKey::new(&mut rng, 2048).unwrap();
    let public_key = private_key.to_public_key();
    let pem = private_key.to_pkcs8_pem(LineEnding::LF).unwrap();
    let encoding_key = EncodingKey::from_rsa_pem(pem.as_bytes()).unwrap();
    let n = URL_SAFE_NO_PAD.encode(public_key.n().to_bytes_be());
    let e = URL_SAFE_NO_PAD.encode(public_key.e().to_bytes_be());
    let jwk = serde_json::json!({
        "kty": "RSA",
        "use": "sig",
        "alg": "RS256",
        "kid": kid,
        "n": n,
        "e": e,
    });
    (encoding_key, jwk)
}

struct MockProbeAndDiscoveryAdapter {
    discovered: Vec<DiscoveredGroup>,
    parsed: Vec<ParsedProduct>,
}

#[async_trait]
impl VendorAdapter for MockProbeAndDiscoveryAdapter {
    fn vendor_slug(&self) -> &'static str {
        "cstserver"
    }

    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError> {
        Ok(self.discovered.clone())
    }

    async fn fetch_group_raw(&self, _external_gid: &str) -> Result<RawFetchPayload, CoreError> {
        Ok(RawFetchPayload {
            bytes: Bytes::from_static(b"<div>mock-probe-fragment</div>"),
            sha256_hex: "probe-hash-v1".to_owned(),
            fetched_at: Utc::now(),
            status_code: 200,
        })
    }

    fn parse_group(
        &self,
        _external_gid: &str,
        _html_fragment: &str,
    ) -> Result<Vec<ParsedProduct>, CoreError> {
        Ok(self.parsed.clone())
    }
}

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

struct SpyWriteBehindStore {
    inner: InMemoryWriteBehindStore,
    list_groups_calls: AtomicUsize,
}

impl SpyWriteBehindStore {
    fn new() -> Self {
        Self {
            inner: InMemoryWriteBehindStore::new(),
            list_groups_calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl WriteBehindStore for SpyWriteBehindStore {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        self.inner
            .record_probe_write_behind(group, targets, stock_events, price_history, audit_logs)
            .await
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
        self.inner.push_audit_logs(logs).await
    }
    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
        self.list_groups_calls.fetch_add(1, Ordering::Relaxed);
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
        self.inner.pop_flush_batch().await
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
async fn challenge1_patch_target_preserves_live_hot_probe_state_before_pg_flush() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos: Repositories = spy.into_repositories();
    seed_cstserver_catalog(repos.groups.as_ref(), repos.targets.as_ref())
        .await
        .unwrap();

    let groups = repos.groups.list_groups(None).await.unwrap();
    let targets = repos
        .targets
        .list_targets(&TargetFilterQuery::default())
        .await
        .unwrap();
    let target_356 = targets.iter().find(|t| t.external_pid == "356").unwrap();
    assert_eq!(target_356.stock_status, StockStatus::Unknown);
    assert_eq!(target_356.price_amount_cents, None);

    let raw_wb = Arc::new(InMemoryWriteBehindStore::new());
    raw_wb.warmup_if_empty(&groups, &targets).await.unwrap();

    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(MockProbeAndDiscoveryAdapter {
        discovered: Vec::new(),
        parsed: vec![ParsedProduct {
            external_pid: "356".to_owned(),
            name: "CVM EPYC LACN2 X2".to_owned(),
            specs: vec![
                "2 Cpu".to_owned(),
                "2GB DDR4 RAM".to_owned(),
                "20G NVMe SSD".to_owned(),
            ],
            stock_status: StockStatus::OutOfStock,
            price_amount_cents: 798,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$ 7.98  USD".to_owned(),
            order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
            store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
        }],
    }));
    let registry = Arc::new(registry);

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        raw_wb,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );

    // Probe gid=33 via WriteBehindStore ONLY (PG still has stale Unknown / None)
    let pipeline = GroupProbePipeline::new(
        registry,
        Arc::clone(&state.cache),
        Arc::clone(&repos.groups),
        Arc::clone(&repos.targets),
        Arc::clone(&repos.price_history),
        Arc::clone(&repos.stock_events),
        Arc::clone(&repos.promos),
        Arc::new(MonitorEventBus::default()),
    )
    .with_write_behind(Arc::clone(&state.write_behind));
    let outcome = pipeline.execute("cstserver", "33").await.unwrap();
    assert!(matches!(outcome, GroupProbeOutcome::Updated { .. }));

    // Confirm PG is still stale while WriteBehindStore is hot
    let pg_before = repos
        .targets
        .get_target_by_id(target_356.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pg_before.stock_status, StockStatus::Unknown);
    assert_eq!(pg_before.price_amount_cents, None);

    let app = build_router_with_state(state.clone());

    // PATCH user fields (customTags & targetPriceCents) before PG flush
    let patch_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .method(Method::PATCH)
                .uri(format!("/api/v1/targets/{}", target_356.id))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({
                        "customTags": ["vip", "watch"],
                        "targetPriceCents": 750,
                        "chinaOptimized": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(patch_resp.status(), StatusCode::OK);
    let patch_json: serde_json::Value =
        serde_json::from_slice(&patch_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(patch_json["stockStatus"], "out_of_stock");
    assert_eq!(patch_json["priceAmountCents"], 798);
    assert_eq!(patch_json["lowestPriceAmountCents"], 798);
    assert_eq!(patch_json["isAllTimeLow"], true);
    assert_eq!(
        patch_json["customTags"],
        serde_json::json!(["vip", "watch"])
    );
    assert_eq!(patch_json["targetPriceCents"], 750);

    // GET /api/v1/targets must ALSO preserve live hot probe state + new PATCH fields
    let get_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/targets?q=LACN2%20X2")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(get_resp.status(), StatusCode::OK);
    let get_json: Vec<serde_json::Value> =
        serde_json::from_slice(&get_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(get_json.len(), 1);
    assert_eq!(get_json[0]["stockStatus"], "out_of_stock");
    assert_eq!(get_json[0]["priceAmountCents"], 798);
    assert_eq!(get_json[0]["isAllTimeLow"], true);
    assert_eq!(
        get_json[0]["customTags"],
        serde_json::json!(["vip", "watch"])
    );
    assert_eq!(get_json[0]["targetPriceCents"], 750);

    // Direct WriteBehindStore check
    let wb_target = state
        .write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await
        .unwrap()
        .into_iter()
        .find(|t| t.id == target_356.id)
        .unwrap();
    assert_eq!(wb_target.stock_status, StockStatus::OutOfStock);
    assert_eq!(wb_target.price_amount_cents, Some(798));
    assert_eq!(wb_target.lowest_price_amount_cents, Some(798));
    assert!(wb_target.last_seen_at.is_some());
    assert_eq!(wb_target.custom_tags, vec!["vip", "watch"]);
    assert_eq!(wb_target.target_price_cents, Some(750));
}

#[tokio::test]
async fn challenge2_oidc_rejects_unverified_admin_email_with_403_and_allows_verified_or_omitted() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let (key, jwk) = build_rsa_keypair_and_jwk("kid-email-check");
    let jwks_uri = format!("{}/jwks.json", server.uri());

    Mock::given(method("GET"))
        .and(path("/issuer/.well-known/openid-configuration"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "issuer": format!("{}/issuer", server.uri()),
            "jwks_uri": jwks_uri,
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/jwks.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "keys": [jwk]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let issuer = format!("{}/issuer", server.uri());
    let config = ServerConfig {
        auth_mode: AuthMode::Oidc,
        master_key_b64: Some(STANDARD.encode([0x22u8; CRYPTO_KEY_BYTE_LEN])),
        oidc_issuer_url: Some(issuer.clone()),
        oidc_client_id: Some("vsm-web".to_owned()),
        oidc_audience: Some("vsm-web".to_owned()),
        admin_oidc_groups: vec!["authentik admins".to_owned()],
        admin_emails: vec!["boss@example.com".to_owned()],
        admin_oidc_subs: vec!["explicit-sub".to_owned()],
        ..ServerConfig::default()
    };

    let (spy, _) = CountingRepositoryStore::new();
    let state = build_test_app_state(
        config,
        spy.into_repositories(),
        Arc::new(InMemoryWriteBehindStore::new()),
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    let now = usize::try_from(Utc::now().timestamp()).unwrap();
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("kid-email-check".to_owned());

    // 1. email_verified: false with matching ADMIN_EMAILS MUST return 403 Forbidden
    let unverified_jwt = jsonwebtoken::encode(
        &header,
        &TestOidcClaims {
            sub: "unverified-user".to_owned(),
            iss: issuer.clone(),
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("boss@example.com".to_owned()),
            email_verified: Some(false),
            name: Some("Unverified".to_owned()),
            groups: Vec::new(),
            is_superuser: Some(false),
        },
        &key,
    )
    .unwrap();
    let resp_unverified = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/targets")
                .header(AUTHORIZATION, format!("Bearer {unverified_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_unverified.status(), StatusCode::FORBIDDEN);

    // 2. email_verified: true with matching ADMIN_EMAILS MUST return 200 OK
    let verified_jwt = jsonwebtoken::encode(
        &header,
        &TestOidcClaims {
            sub: "verified-user".to_owned(),
            iss: issuer.clone(),
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("BOSS@EXAMPLE.COM".to_owned()),
            email_verified: Some(true),
            name: Some("Verified Boss".to_owned()),
            groups: Vec::new(),
            is_superuser: None,
        },
        &key,
    )
    .unwrap();
    let resp_verified = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {verified_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_verified.status(), StatusCode::OK);

    // 3. email_verified omitted with matching ADMIN_EMAILS MUST return 200 OK
    let omitted_jwt = jsonwebtoken::encode(
        &header,
        &TestOidcClaims {
            sub: "omitted-verified-user".to_owned(),
            iss: issuer.clone(),
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("boss@example.com".to_owned()),
            email_verified: None,
            name: Some("Omitted Claim Boss".to_owned()),
            groups: Vec::new(),
            is_superuser: None,
        },
        &key,
    )
    .unwrap();
    let resp_omitted = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {omitted_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_omitted.status(), StatusCode::OK);

    // 4. email_verified: false STILL succeeds if another independent predicate matches (e.g. group)
    let group_admin_jwt = jsonwebtoken::encode(
        &header,
        &TestOidcClaims {
            sub: "group-admin-unverified-email".to_owned(),
            iss: issuer,
            aud: "vsm-web".to_owned(),
            exp: now + 600,
            nbf: now - 10,
            email: Some("boss@example.com".to_owned()),
            email_verified: Some(false),
            name: Some("Group Admin".to_owned()),
            groups: vec!["Authentik Admins".to_owned()],
            is_superuser: None,
        },
        &key,
    )
    .unwrap();
    let resp_group = app
        .oneshot(
            Request::builder()
                .uri("/api/v1/auth/me")
                .header(AUTHORIZATION, format!("Bearer {group_admin_jwt}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_group.status(), StatusCode::OK);
}

#[tokio::test]
async fn challenge3_discovery_preserves_hot_group_probe_and_user_state() {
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

    // Mutate gid=33 in WriteBehindStore ONLY (not flushed to PG)
    let mut hot_33 = groups
        .iter()
        .find(|g| g.external_gid == "33")
        .unwrap()
        .clone();
    let probed_at = Utc::now();
    hot_33.consecutive_failures = 3;
    hot_33.last_error = Some("upstream 502 bad gateway".to_owned());
    hot_33.last_hash = Some("sha256-live-hash".to_owned());
    hot_33.last_probed_at = Some(probed_at);
    hot_33.region_code = "us-west-custom".to_owned();
    hot_33.enabled = false;
    hot_33.poll_interval_secs = 120;
    wb.upsert_group_hot(&hot_33).await.unwrap();

    let mut registry = VendorRegistry::new();
    registry.register(Arc::new(MockProbeAndDiscoveryAdapter {
        discovered: vec![
            DiscoveredGroup {
                external_gid: "33".to_owned(),
                name: "LA CN2 Renamed".to_owned(),
                icon_url: Some("https://cstserver.com/la-new.svg".to_owned()),
                inferred_region: "us-lax".to_owned(),
                inferred_china_optimized: false,
                inferred_route_types: vec![RouteType::Standard],
            },
            DiscoveredGroup {
                external_gid: "88".to_owned(),
                name: "Brand New Group".to_owned(),
                icon_url: None,
                inferred_region: "jp-tyo".to_owned(),
                inferred_china_optimized: true,
                inferred_route_types: vec![RouteType::Softbank],
            },
        ],
        parsed: Vec::new(),
    }));

    let controller = SchedulerController::new(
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
    );

    let summary = controller.run_discovery_once().await.unwrap();
    assert_eq!(summary.vendors_scanned, 1);
    assert_eq!(summary.groups_discovered, 2);

    let hot_after = wb.list_groups_hot().await.unwrap();
    let g33 = hot_after.iter().find(|g| g.external_gid == "33").unwrap();
    assert_eq!(g33.name, "LA CN2 Renamed");
    assert_eq!(
        g33.icon_url.as_deref(),
        Some("https://cstserver.com/la-new.svg")
    );
    assert_eq!(g33.consecutive_failures, 3);
    assert_eq!(g33.last_error.as_deref(), Some("upstream 502 bad gateway"));
    assert_eq!(g33.last_hash.as_deref(), Some("sha256-live-hash"));
    assert_eq!(g33.last_probed_at, Some(probed_at));
    assert_eq!(g33.region_code, "us-west-custom");
    assert!(!g33.enabled);
    assert_eq!(g33.poll_interval_secs, 120);

    let g88 = hot_after.iter().find(|g| g.external_gid == "88").unwrap();
    assert_eq!(g88.name, "Brand New Group");
    assert_eq!(g88.region_code, "jp-tyo");
}

#[tokio::test]
async fn challenge4_alerts_endpoint_returns_buffered_audit_logs_pre_flush_and_merges_post_flush() {
    let (spy, _) = CountingRepositoryStore::new();
    let repos = spy.into_repositories();
    let flush_sink = Arc::new(InMemoryFlushSink {
        audit_logs: Arc::clone(&repos.audit_logs),
    });

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        Arc::new(InMemoryWriteBehindStore::new()),
        Some(flush_sink),
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );

    // Emit domain events through AuditObserver wired with state.write_behind (ServerWriteBehindStore)
    let observer = AuditObserver::new(Arc::clone(&repos.audit_logs))
        .with_write_behind(Arc::clone(&state.write_behind));
    let target_id = Uuid::new_v4();
    observer
        .on_event(&MonitorEvent {
            kind: MonitorEventKind::StockChanged,
            vendor_slug: "cstserver".to_owned(),
            group_id: None,
            target_id: Some(target_id),
            payload: serde_json::json!({ "seq": 1 }),
            occurred_at: Utc::now(),
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(2)).await;
    observer
        .on_event(&MonitorEvent {
            kind: MonitorEventKind::PriceChanged,
            vendor_slug: "cstserver".to_owned(),
            group_id: None,
            target_id: Some(target_id),
            payload: serde_json::json!({ "seq": 2 }),
            occurred_at: Utc::now(),
        })
        .await
        .unwrap();

    // Confirm PG audit_logs is still empty prior to flush
    assert!(repos
        .audit_logs
        .list_audit_logs(10)
        .await
        .unwrap()
        .is_empty());

    let app = build_router_with_state(state.clone());

    // 1. Pre-flush GET /api/v1/alerts immediately returns buffered entries (newest first)
    let pre_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(pre_resp.status(), StatusCode::OK);
    let pre_json: Vec<serde_json::Value> =
        serde_json::from_slice(&pre_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pre_json.len(), 2);
    assert_eq!(pre_json[0]["eventType"], "event_price_changed");
    assert_eq!(pre_json[1]["eventType"], "event_stock_changed");

    // 2. Flush via POST /api/v1/admin/flush-now -> moves to PG & clears ServerWriteBehindStore buffer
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
    assert_eq!(flush_json["auditLogsFlushed"], 2);

    // 3. Post-flush GET /api/v1/alerts returns flushed PG logs without duplicates
    let post_resp = app
        .clone()
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(post_resp.status(), StatusCode::OK);
    let post_json: Vec<serde_json::Value> =
        serde_json::from_slice(&post_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(post_json.len(), 2);

    // 4. Push another pending log after flush -> merges PG (2) + pending (1) = 3 items, newest first
    tokio::time::sleep(Duration::from_millis(2)).await;
    state
        .write_behind
        .push_audit_logs(&[NewAuditLogEntry {
            event_type: "alert_restock".to_owned(),
            channel_type: None,
            vendor_slug: Some("cstserver".to_owned()),
            group_id: None,
            target_id: Some(target_id),
            actor_sub: None,
            recipient_summary: None,
            status: "sent".to_owned(),
            message: Some("restocked after flush".to_owned()),
            metadata: serde_json::json!({ "seq": 3 }),
        }])
        .await
        .unwrap();

    let merged_resp = app
        .oneshot(with_loopback_connect_info(
            Request::builder()
                .uri("/api/v1/alerts")
                .body(Body::empty())
                .unwrap(),
        ))
        .await
        .unwrap();
    assert_eq!(merged_resp.status(), StatusCode::OK);
    let merged_json: Vec<serde_json::Value> =
        serde_json::from_slice(&merged_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(merged_json.len(), 3);
    assert_eq!(merged_json[0]["eventType"], "alert_restock");
}

#[tokio::test]
async fn polish_identical_timestamp_history_tiebreaker_and_poller_group_cache_work() {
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

    let wb_spy = Arc::new(SpyWriteBehindStore::new());
    wb_spy.warmup_if_empty(&groups, &targets).await.unwrap();

    // Push 2 pending price entries and 2 pending stock events with the EXACT SAME timestamp
    let same_ts = Utc::now();
    wb_spy
        .push_price_history(&[
            NewPriceHistoryEntry {
                target_id: target_356_id,
                price_amount_cents: 999,
                price_currency: "USD".to_owned(),
                billing_cycle: "monthly".to_owned(),
                price_display: "$9.99 USD".to_owned(),
                recorded_at: same_ts,
            },
            NewPriceHistoryEntry {
                target_id: target_356_id,
                price_amount_cents: 777,
                price_currency: "USD".to_owned(),
                billing_cycle: "monthly".to_owned(),
                price_display: "$7.77 USD".to_owned(),
                recorded_at: same_ts,
            },
        ])
        .await
        .unwrap();
    wb_spy
        .push_stock_events(&[
            NewStockEvent {
                target_id: target_356_id,
                from_status: StockStatus::Unknown,
                to_status: StockStatus::OutOfStock,
                reason: Some("first".to_owned()),
                recorded_at: same_ts,
            },
            NewStockEvent {
                target_id: target_356_id,
                from_status: StockStatus::OutOfStock,
                to_status: StockStatus::InStock,
                reason: Some("second".to_owned()),
                recorded_at: same_ts,
            },
        ])
        .await
        .unwrap();

    let state = build_test_app_state(
        ServerConfig::default(),
        repos.clone(),
        Arc::clone(&wb_spy) as Arc<dyn WriteBehindStore>,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    let app = build_router_with_state(state);

    let hist_resp = app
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
    // Newer RPUSHed entry (777 / "second") must sort BEFORE older RPUSHed entry (999 / "first")
    assert_eq!(hist_json["priceHistory"][0]["priceAmountCents"], 777);
    assert_eq!(hist_json["priceHistory"][1]["priceAmountCents"], 999);
    assert_eq!(hist_json["stockEvents"][0]["reason"], "second");
    assert_eq!(hist_json["stockEvents"][1]["reason"], "first");

    // Verify poller loop caches hot groups instead of calling list_groups_hot() every 1s tick
    let calls_before = wb_spy.list_groups_calls.load(Ordering::Relaxed);
    let controller = Arc::new(SchedulerController::new(
        Arc::new(ServerConfig {
            pg_flush_interval_secs: 3600,
            discovery_interval_secs: 3600,
            ..ServerConfig::default()
        }),
        Arc::clone(&repos.groups),
        Arc::clone(&wb_spy) as Arc<dyn WriteBehindStore>,
        Arc::new(VendorRegistry::new()),
        Arc::new(NoopProber),
        Arc::new(JitteredPollingStrategy::new(
            Duration::from_secs(60),
            Duration::from_secs(10),
            2,
        )),
        MonitorEventBus::default(),
    ));
    let flusher = Arc::new(PgWriteBehindFlusher::new(
        Arc::clone(&wb_spy) as Arc<dyn WriteBehindStore>,
        None,
    ));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let handles = spawn_scheduler_tasks(controller, flusher, shutdown_rx);
    tokio::time::sleep(Duration::from_millis(2300)).await;
    let _ = shutdown_tx.send(true);
    for h in handles {
        let _ = h.await;
    }
    let calls_after = wb_spy.list_groups_calls.load(Ordering::Relaxed);
    assert_eq!(
        calls_after - calls_before,
        1,
        "poller loop should cache hot groups for 30s instead of querying Redis every 1s"
    );
}
