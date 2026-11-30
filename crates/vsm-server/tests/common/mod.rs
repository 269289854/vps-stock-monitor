#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::ConnectInfo;
use chrono::{DateTime, Utc};
use http::Request;
use uuid::Uuid;
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::TieredGroupCache;
use vsm_core::constants::{CRYPTO_KEY_BYTE_LEN, DEFAULT_REDIS_KEY_PREFIX};
use vsm_core::crypto::EnvelopeCipher;
use vsm_core::domain::{
    AggregatedPromo, AuditLogEntry, CreatePromoCmd, GroupHeartbeatUpdate, MonitorGroup,
    MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent, NotificationChannelType,
    NotificationSettingsRecord, PriceHistoryEntry, PromoCode, StockEvent, TargetFilterQuery,
    UpdatePromoCmd, UpdateTargetCmd, UpsertGroupCmd, UpsertTargetCmd, UpsertUserCmd, UserRecord,
};
use vsm_core::error::CoreError;
use vsm_core::events::MonitorEventBus;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::polling::JitteredPollingStrategy;
use vsm_core::traits::{
    AuditLogRepository, GroupRepository, PriceHistoryRepository, PromoRepository,
    SettingsRepository, StockEventRepository, TargetRepository, UserRepository,
};
use vsm_core::{InMemoryWriteBehindStore, WriteBehindStore};
use vsm_server::auth::HybridAuthService;
use vsm_server::config::ServerConfig;
use vsm_server::flusher::{BatchFlushSink, PgWriteBehindFlusher};
use vsm_server::repo::in_memory::InMemoryRepositoryStore;
use vsm_server::repo::Repositories;
use vsm_server::state::{AppState, PromoHotCache, SchedulerTrigger, UnavailableSchedulerTrigger};
use vsm_server::write_behind::ServerWriteBehindStore;

#[derive(Default)]
pub struct PgQueryCounters {
    pub group_reads: AtomicUsize,
    pub group_writes: AtomicUsize,
    pub target_reads: AtomicUsize,
    pub target_writes: AtomicUsize,
    pub price_history_writes: AtomicUsize,
    pub stock_event_writes: AtomicUsize,
    pub audit_log_writes: AtomicUsize,
    pub user_upserts: AtomicUsize,
}

/// Spy wrapper around `InMemoryRepositoryStore` counting every PG-equivalent call.
pub struct CountingRepositoryStore {
    pub inner: InMemoryRepositoryStore,
    pub counters: Arc<PgQueryCounters>,
}

impl CountingRepositoryStore {
    pub fn new() -> (Self, Arc<PgQueryCounters>) {
        let counters = Arc::new(PgQueryCounters::default());
        (
            Self {
                inner: InMemoryRepositoryStore::new(),
                counters: Arc::clone(&counters),
            },
            counters,
        )
    }

    pub fn into_repositories(self) -> Repositories {
        let store = Arc::new(self);
        Repositories {
            groups: Arc::clone(&store) as Arc<dyn GroupRepository>,
            targets: Arc::clone(&store) as Arc<dyn TargetRepository>,
            price_history: Arc::clone(&store) as Arc<dyn PriceHistoryRepository>,
            stock_events: Arc::clone(&store) as Arc<dyn StockEventRepository>,
            promos: Arc::clone(&store) as Arc<dyn PromoRepository>,
            settings: Arc::clone(&store) as Arc<dyn SettingsRepository>,
            audit_logs: Arc::clone(&store) as Arc<dyn AuditLogRepository>,
            users: store as Arc<dyn UserRepository>,
        }
    }
}

#[async_trait]
impl GroupRepository for CountingRepositoryStore {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError> {
        self.counters.group_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.list_groups(vendor_slug).await
    }
    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError> {
        self.counters.group_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.get_group_by_id(id).await
    }
    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError> {
        self.counters.group_reads.fetch_add(1, Ordering::Relaxed);
        self.inner
            .get_group_by_vendor_gid(vendor_slug, external_gid)
            .await
    }
    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError> {
        self.counters.group_writes.fetch_add(1, Ordering::Relaxed);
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
        self.counters.group_writes.fetch_add(1, Ordering::Relaxed);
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
        self.counters.group_writes.fetch_add(1, Ordering::Relaxed);
        self.inner.batch_checkpoint_heartbeats(updates).await
    }
}

#[async_trait]
impl TargetRepository for CountingRepositoryStore {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        self.counters.target_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.list_targets(filter).await
    }
    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError> {
        self.counters.target_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.list_targets_in_group(group_id).await
    }
    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        self.counters.target_reads.fetch_add(1, Ordering::Relaxed);
        self.inner.get_target_by_id(id).await
    }
    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError> {
        self.counters.target_writes.fetch_add(1, Ordering::Relaxed);
        self.inner.upsert_target(cmd).await
    }
    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        self.counters.target_writes.fetch_add(1, Ordering::Relaxed);
        self.inner.save_target_state(target).await
    }
    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError> {
        self.counters.target_writes.fetch_add(1, Ordering::Relaxed);
        self.inner.update_target_user_fields(id, cmd).await
    }
}

#[async_trait]
impl PriceHistoryRepository for CountingRepositoryStore {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError> {
        self.counters
            .price_history_writes
            .fetch_add(1, Ordering::Relaxed);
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

#[async_trait]
impl StockEventRepository for CountingRepositoryStore {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError> {
        self.counters
            .stock_event_writes
            .fetch_add(1, Ordering::Relaxed);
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

#[async_trait]
impl PromoRepository for CountingRepositoryStore {
    async fn list_promos(&self) -> Result<Vec<PromoCode>, CoreError> {
        self.inner.list_promos().await
    }
    async fn list_active_promos_for_target(
        &self,
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<AggregatedPromo>, CoreError> {
        self.inner
            .list_active_promos_for_target(vendor_slug, group_id, target_id, now)
            .await
    }
    async fn create_promo(&self, cmd: CreatePromoCmd) -> Result<PromoCode, CoreError> {
        self.inner.create_promo(cmd).await
    }
    async fn update_promo(&self, id: Uuid, cmd: UpdatePromoCmd) -> Result<PromoCode, CoreError> {
        self.inner.update_promo(id, cmd).await
    }
    async fn delete_promo(&self, id: Uuid) -> Result<(), CoreError> {
        self.inner.delete_promo(id).await
    }
}

#[async_trait]
impl SettingsRepository for CountingRepositoryStore {
    async fn get_notification_setting(
        &self,
        channel_type: NotificationChannelType,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError> {
        self.inner.get_notification_setting(channel_type).await
    }
    async fn upsert_notification_setting(
        &self,
        channel_type: NotificationChannelType,
        enabled: bool,
        config_encrypted: &str,
        config_hint: &str,
        updated_by: Option<Uuid>,
    ) -> Result<NotificationSettingsRecord, CoreError> {
        self.inner
            .upsert_notification_setting(
                channel_type,
                enabled,
                config_encrypted,
                config_hint,
                updated_by,
            )
            .await
    }
}

#[async_trait]
impl AuditLogRepository for CountingRepositoryStore {
    async fn append_audit_log(&self, entry: NewAuditLogEntry) -> Result<AuditLogEntry, CoreError> {
        self.counters
            .audit_log_writes
            .fetch_add(1, Ordering::Relaxed);
        self.inner.append_audit_log(entry).await
    }
    async fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>, CoreError> {
        self.inner.list_audit_logs(limit).await
    }
}

#[async_trait]
impl UserRepository for CountingRepositoryStore {
    async fn upsert_user(&self, cmd: UpsertUserCmd) -> Result<UserRecord, CoreError> {
        self.counters.user_upserts.fetch_add(1, Ordering::Relaxed);
        self.inner.upsert_user(cmd).await
    }
    async fn get_user_by_id(&self, id: Uuid) -> Result<Option<UserRecord>, CoreError> {
        self.inner.get_user_by_id(id).await
    }
    async fn get_user_by_sub(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        self.inner.get_user_by_sub(oidc_sub).await
    }
}

pub fn build_test_app_state(
    config: ServerConfig,
    repos: Repositories,
    write_behind: Arc<dyn WriteBehindStore>,
    flush_sink: Option<Arc<dyn BatchFlushSink>>,
    notifiers: NotifierRegistry,
    registry: VendorRegistry,
    scheduler: Option<Arc<dyn SchedulerTrigger>>,
) -> AppState {
    let config = Arc::new(config);
    let cipher = Arc::new(EnvelopeCipher::from_bytes([0x33u8; CRYPTO_KEY_BYTE_LEN]));
    let http = reqwest::Client::new();
    let server_write_behind = Arc::new(ServerWriteBehindStore::new(write_behind));
    let write_behind: Arc<dyn WriteBehindStore> =
        Arc::clone(&server_write_behind) as Arc<dyn WriteBehindStore>;
    let auth = Arc::new(HybridAuthService::new(
        Arc::clone(&config),
        Arc::clone(&repos.users),
        Arc::clone(&write_behind),
        http.clone(),
    ));
    let flusher = Arc::new(PgWriteBehindFlusher::new(
        Arc::clone(&write_behind),
        flush_sink,
    ));

    AppState {
        config,
        repos,
        cipher,
        cache: Arc::new(TieredGroupCache::new(DEFAULT_REDIS_KEY_PREFIX, None)),
        redis_cache: None,
        write_behind,
        server_write_behind,
        flusher,
        promo_cache: Arc::new(PromoHotCache::new(None)),
        registry: Arc::new(registry),
        notifiers: Arc::new(notifiers),
        polling: Arc::new(JitteredPollingStrategy::default()),
        event_bus: MonitorEventBus::default(),
        auth,
        http,
        scheduler: scheduler.unwrap_or_else(|| Arc::new(UnavailableSchedulerTrigger)),
    }
}

pub fn build_default_test_state() -> (AppState, Arc<InMemoryWriteBehindStore>) {
    let wb = Arc::new(InMemoryWriteBehindStore::new());
    let repos = InMemoryRepositoryStore::new().into_repositories();
    let state = build_test_app_state(
        ServerConfig::default(),
        repos,
        Arc::clone(&wb) as Arc<dyn WriteBehindStore>,
        None,
        NotifierRegistry::new(),
        VendorRegistry::new(),
        None,
    );
    (state, wb)
}

pub fn with_loopback_connect_info<B>(mut req: Request<B>) -> Request<B> {
    req.extensions_mut().insert(ConnectInfo(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        41234,
    )));
    req
}
