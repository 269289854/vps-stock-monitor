//! Core async/sync trait boundaries isolating vendor adapters, repositories,
//! notification strategies, polling strategies, and tiered caching.

use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::domain::{
    AggregatedPromo, AuditLogEntry, CreatePromoCmd, DiscoveredGroup, FlushStatusRecord,
    GroupHeartbeatUpdate, MonitorGroup, MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry,
    NewStockEvent, NotificationChannelType, NotificationSettingsRecord, ParsedProduct,
    PriceHistoryEntry, PromoCode, RawFetchPayload, RenderedAlert, StockEvent, TargetFilterQuery,
    UpdatePromoCmd, UpdateTargetCmd, UpsertGroupCmd, UpsertTargetCmd, UpsertUserCmd, UserRecord,
    WriteBehindBatch,
};
use crate::error::CoreError;

/// Adapter boundary for vendor-specific catalog discovery, batch fetch, and parsing.
#[async_trait]
pub trait VendorAdapter: Send + Sync {
    fn vendor_slug(&self) -> &'static str;
    async fn discover_groups(&self) -> Result<Vec<DiscoveredGroup>, CoreError>;
    async fn fetch_group_raw(&self, external_gid: &str) -> Result<RawFetchPayload, CoreError>;
    fn parse_group(
        &self,
        external_gid: &str,
        html_fragment: &str,
    ) -> Result<Vec<ParsedProduct>, CoreError>;
}

/// Persistence boundary for `monitor_groups`.
#[async_trait]
pub trait GroupRepository: Send + Sync {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError>;
    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError>;
    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError>;
    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError>;
    async fn update_group_probe_state(
        &self,
        group_id: Uuid,
        last_hash: Option<&str>,
        last_probed_at: DateTime<Utc>,
        consecutive_failures: i32,
        last_error: Option<&str>,
    ) -> Result<(), CoreError>;
    async fn batch_checkpoint_heartbeats(
        &self,
        updates: &[GroupHeartbeatUpdate],
    ) -> Result<u64, CoreError>;
}

/// Persistence boundary for `monitor_targets`.
#[async_trait]
pub trait TargetRepository: Send + Sync {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError>;
    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError>;
    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError>;
    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError>;
    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError>;
    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError>;
}

/// Append-only persistence boundary for `price_history`.
#[async_trait]
pub trait PriceHistoryRepository: Send + Sync {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError>;
    async fn list_price_history(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<PriceHistoryEntry>, CoreError>;
}

/// Append-only persistence boundary for `stock_events`.
#[async_trait]
pub trait StockEventRepository: Send + Sync {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError>;
    async fn list_stock_events(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StockEvent>, CoreError>;
}

/// Persistence boundary for 3-tier `promo_codes`.
#[async_trait]
pub trait PromoRepository: Send + Sync {
    async fn list_promos(&self) -> Result<Vec<PromoCode>, CoreError>;
    async fn list_active_promos_for_target(
        &self,
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<AggregatedPromo>, CoreError>;
    async fn create_promo(&self, cmd: CreatePromoCmd) -> Result<PromoCode, CoreError>;
    async fn update_promo(&self, id: Uuid, cmd: UpdatePromoCmd) -> Result<PromoCode, CoreError>;
    async fn delete_promo(&self, id: Uuid) -> Result<(), CoreError>;
}

/// Persistence boundary for `notification_settings`.
#[async_trait]
pub trait SettingsRepository: Send + Sync {
    async fn get_notification_setting(
        &self,
        channel_type: NotificationChannelType,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError>;
    async fn upsert_notification_setting(
        &self,
        channel_type: NotificationChannelType,
        enabled: bool,
        config_encrypted: &str,
        config_hint: &str,
        updated_by: Option<Uuid>,
    ) -> Result<NotificationSettingsRecord, CoreError>;
}

/// Persistence boundary for `audit_logs`.
#[async_trait]
pub trait AuditLogRepository: Send + Sync {
    async fn append_audit_log(&self, entry: NewAuditLogEntry) -> Result<AuditLogEntry, CoreError>;
    async fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>, CoreError>;
}

/// Persistence boundary for `users`.
#[async_trait]
pub trait UserRepository: Send + Sync {
    async fn upsert_user(&self, cmd: UpsertUserCmd) -> Result<UserRecord, CoreError>;
    async fn get_user_by_id(&self, id: Uuid) -> Result<Option<UserRecord>, CoreError>;
    async fn get_user_by_sub(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError>;
}

/// Strategy boundary for alert notification delivery channels.
#[async_trait]
pub trait NotificationStrategy: Send + Sync {
    fn channel_type(&self) -> NotificationChannelType;
    async fn send(
        &self,
        channel_config_json: &serde_json::Value,
        alert: &RenderedAlert,
    ) -> Result<(), CoreError>;
}

/// Strategy boundary for polling cadence and concurrency control.
pub trait PollingStrategy: Send + Sync {
    fn next_delay(&self, base_interval: Duration, consecutive_failures: i32) -> Duration;
    fn group_concurrency(&self) -> usize;
}

/// Tiered cache & singleflight coordination boundary (`vsm:v1:` prefix, positive `EX` TTL).
#[async_trait]
pub trait GroupCache: Send + Sync {
    async fn get_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<String>, CoreError>;
    async fn set_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
        sha256_hex: &str,
        ttl: Duration,
    ) -> Result<(), CoreError>;
    async fn try_acquire_cooldown(&self, key: &str, ttl: Duration) -> Result<bool, CoreError>;
    async fn clear_cooldown(&self, _key: &str) -> Result<(), CoreError> {
        Ok(())
    }
    async fn acquire_singleflight_lock(&self, key: &str, ttl: Duration) -> Result<bool, CoreError>;
    async fn release_singleflight_lock(&self, key: &str) -> Result<(), CoreError>;
}

/// Redis DB 5 Write-Behind buffer and hot read store (`vsm:v1:wb:*`) decoupled from
/// periodic PostgreSQL batch flushing.
#[async_trait]
pub trait WriteBehindStore: Send + Sync {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError>;
    async fn upsert_group_hot(&self, group: &MonitorGroup) -> Result<(), CoreError>;
    async fn upsert_target_hot(&self, target: &MonitorTarget) -> Result<(), CoreError>;
    async fn patch_target_user_fields_hot(
        &self,
        updated_from_pg: &MonitorTarget,
    ) -> Result<MonitorTarget, CoreError> {
        let hot_existing = self
            .list_targets_hot(&TargetFilterQuery {
                group_id: Some(updated_from_pg.group_id),
                ..TargetFilterQuery::default()
            })
            .await?
            .into_iter()
            .find(|t| t.id == updated_from_pg.id);
        let merged = match hot_existing {
            Some(mut hot) => {
                hot.apply_user_editable_fields(updated_from_pg, true);
                hot.updated_at = updated_from_pg.updated_at;
                hot
            }
            None => updated_from_pg.clone(),
        };
        self.upsert_target_hot(&merged).await?;
        Ok(merged)
    }
    async fn push_stock_events(&self, events: &[NewStockEvent]) -> Result<(), CoreError>;
    async fn push_price_history(&self, entries: &[NewPriceHistoryEntry]) -> Result<(), CoreError>;
    async fn push_audit_logs(&self, logs: &[NewAuditLogEntry]) -> Result<(), CoreError>;
    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError>;
    async fn list_targets_hot(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError>;
    async fn get_pending_stock_events(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewStockEvent>, CoreError>;
    async fn get_pending_price_history(
        &self,
        target_id: Uuid,
    ) -> Result<Vec<NewPriceHistoryEntry>, CoreError>;
    async fn get_cached_user(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError>;
    async fn set_cached_user(&self, user: &UserRecord, ttl: Duration) -> Result<(), CoreError>;
    async fn pop_flush_batch(&self) -> Result<WriteBehindBatch, CoreError>;
    async fn get_flush_status(&self) -> Result<Option<FlushStatusRecord>, CoreError>;
    async fn set_flush_status(&self, status: &FlushStatusRecord) -> Result<(), CoreError>;
    async fn warmup_if_empty(
        &self,
        groups: &[MonitorGroup],
        targets: &[MonitorTarget],
    ) -> Result<bool, CoreError>;
}
