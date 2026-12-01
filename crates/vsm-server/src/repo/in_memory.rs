//! Thread-safe in-memory repository store implementing all 8 `vsm-core` repository traits.
//!
//! Mirrors PostgreSQL constraints, cascade rules, filtering, and ordering semantics
//! for fast deterministic unit and integration testing without a live database.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use tokio::sync::RwLock;
use uuid::Uuid;
use vsm_core::constants::{DEFAULT_PRICE_COOLDOWN_SECS, DEFAULT_RESTOCK_COOLDOWN_SECS};
use vsm_core::domain::{
    AggregatedPromo, AuditLogEntry, CreatePromoCmd, GroupHeartbeatUpdate, MonitorGroup,
    MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent, NotificationChannelType,
    NotificationSettingsRecord, PriceHistoryEntry, PromoCode, PromoScopeType, StockEvent,
    StockStatus, TargetFilterQuery, UpdatePromoCmd, UpdateTargetCmd, UpsertGroupCmd,
    UpsertTargetCmd, UpsertUserCmd, UserRecord,
};
use vsm_core::error::CoreError;
use vsm_core::traits::{
    AuditLogRepository, GroupRepository, PriceHistoryRepository, PromoRepository,
    SettingsRepository, StockEventRepository, TargetRepository, UserRepository,
};
use vsm_core::url_guard::validate_http_url;

use super::{
    validate_create_promo_cmd, validate_update_promo_cmd, validate_update_target_cmd, Repositories,
};

#[derive(Default)]
struct StoreState {
    users_by_id: HashMap<Uuid, UserRecord>,
    users_by_sub: HashMap<String, Uuid>,
    groups: Vec<MonitorGroup>,
    targets: Vec<MonitorTarget>,
    price_history: Vec<PriceHistoryEntry>,
    stock_events: Vec<StockEvent>,
    promos: Vec<PromoCode>,
    settings: HashMap<NotificationChannelType, NotificationSettingsRecord>,
    audit_logs: Vec<AuditLogEntry>,
}

/// In-memory repository store implementing all 8 repository traits.
#[derive(Clone, Default)]
pub struct InMemoryRepositoryStore {
    state: Arc<RwLock<StoreState>>,
    next_seq_id: Arc<AtomicI64>,
}

impl InMemoryRepositoryStore {
    /// Creates a new empty `InMemoryRepositoryStore`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(RwLock::new(StoreState::default())),
            next_seq_id: Arc::new(AtomicI64::new(1)),
        }
    }

    /// Bundles this store into a `Repositories` trait container.
    #[must_use]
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
impl GroupRepository for InMemoryRepositoryStore {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError> {
        let guard = self.state.read().await;
        let filter_slug = vendor_slug.map(str::trim).filter(|s| !s.is_empty());
        let mut items: Vec<MonitorGroup> = guard
            .groups
            .iter()
            .filter(|g| filter_slug.is_none_or(|slug| g.vendor_slug == slug))
            .cloned()
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.name.cmp(&b.name)));
        Ok(items)
    }

    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError> {
        let guard = self.state.read().await;
        Ok(guard.groups.iter().find(|g| g.id == id).cloned())
    }

    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError> {
        let guard = self.state.read().await;
        Ok(guard
            .groups
            .iter()
            .find(|g| g.vendor_slug == vendor_slug && g.external_gid == external_gid)
            .cloned())
    }

    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError> {
        if cmd.poll_interval_secs <= 0 {
            return Err(CoreError::InvalidInput(
                "pollIntervalSecs must be positive".to_owned(),
            ));
        }
        let now = Utc::now();
        let mut guard = self.state.write().await;
        if let Some(existing) = guard
            .groups
            .iter_mut()
            .find(|g| g.vendor_slug == cmd.vendor_slug && g.external_gid == cmd.external_gid)
        {
            existing.name = cmd.name;
            if cmd.icon_url.is_some() {
                existing.icon_url = cmd.icon_url;
            }
            existing.updated_at = now;
            return Ok(existing.clone());
        }

        let created = MonitorGroup {
            id: Uuid::new_v4(),
            vendor_slug: cmd.vendor_slug,
            external_gid: cmd.external_gid,
            name: cmd.name,
            icon_url: cmd.icon_url,
            region_code: cmd.region_code,
            china_optimized: cmd.china_optimized,
            route_types: cmd.route_types,
            enabled: true,
            poll_interval_secs: cmd.poll_interval_secs,
            last_hash: None,
            last_probed_at: None,
            last_checkpoint_at: None,
            consecutive_failures: 0,
            last_error: None,
            created_at: now,
            updated_at: now,
        };
        guard.groups.push(created.clone());
        Ok(created)
    }

    async fn update_group_probe_state(
        &self,
        group_id: Uuid,
        last_hash: Option<&str>,
        last_probed_at: DateTime<Utc>,
        consecutive_failures: i32,
        last_error: Option<&str>,
    ) -> Result<(), CoreError> {
        let mut guard = self.state.write().await;
        let group = guard
            .groups
            .iter_mut()
            .find(|g| g.id == group_id)
            .ok_or_else(|| CoreError::NotFound(format!("monitor group {group_id} not found")))?;
        group.last_hash = last_hash.map(ToOwned::to_owned);
        group.last_probed_at = Some(last_probed_at);
        group.consecutive_failures = consecutive_failures.max(0);
        group.last_error = last_error.map(ToOwned::to_owned);
        group.updated_at = Utc::now();
        Ok(())
    }

    async fn batch_checkpoint_heartbeats(
        &self,
        updates: &[GroupHeartbeatUpdate],
    ) -> Result<u64, CoreError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let mut guard = self.state.write().await;
        let now = Utc::now();
        let mut updated_count = 0u64;
        for upd in updates {
            if let Some(group) = guard.groups.iter_mut().find(|g| g.id == upd.group_id) {
                group.last_probed_at = Some(upd.last_probed_at);
                group.last_checkpoint_at = Some(upd.last_checkpoint_at);
                group.updated_at = now;
                updated_count = updated_count.saturating_add(1);
            }
        }
        Ok(updated_count)
    }
}

#[async_trait]
impl TargetRepository for InMemoryRepositoryStore {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let guard = self.state.read().await;
        let vendor_slug = filter
            .vendor_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let region_code = filter
            .region_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let tag = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let q_lower = filter
            .q
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);

        let mut items: Vec<MonitorTarget> = guard
            .targets
            .iter()
            .filter(|t| vendor_slug.is_none_or(|slug| t.vendor_slug == slug))
            .filter(|t| filter.group_id.is_none_or(|gid| t.group_id == gid))
            .filter(|t| region_code.is_none_or(|rc| t.region_code.eq_ignore_ascii_case(rc)))
            .filter(|t| {
                filter
                    .route_type
                    .is_none_or(|rt| t.route_types.contains(&rt))
            })
            .filter(|t| {
                filter
                    .china_optimized
                    .is_none_or(|co| t.china_optimized == co)
            })
            .filter(|t| filter.stock_status.is_none_or(|st| t.stock_status == st))
            .filter(|t| tag.is_none_or(|tg| t.custom_tags.iter().any(|c| c == tg)))
            .filter(|t| {
                q_lower.as_ref().is_none_or(|needle| {
                    t.name.to_ascii_lowercase().contains(needle)
                        || t.external_pid.to_ascii_lowercase().contains(needle)
                        || t.vendor_slug.to_ascii_lowercase().contains(needle)
                        || t.region_code.to_ascii_lowercase().contains(needle)
                        || t.specs
                            .iter()
                            .any(|spec| spec.to_ascii_lowercase().contains(needle))
                })
            })
            .cloned()
            .collect();

        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.name.cmp(&b.name)));
        Ok(items)
    }

    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError> {
        let guard = self.state.read().await;
        let mut items: Vec<MonitorTarget> = guard
            .targets
            .iter()
            .filter(|t| t.group_id == group_id)
            .cloned()
            .collect();
        items.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.name.cmp(&b.name)));
        Ok(items)
    }

    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        let guard = self.state.read().await;
        Ok(guard.targets.iter().find(|t| t.id == id).cloned())
    }

    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError> {
        let order_url = validate_http_url(&cmd.order_url)?;
        let store_url = validate_http_url(&cmd.store_url)?;
        let now = Utc::now();

        let mut guard = self.state.write().await;
        if !guard.groups.iter().any(|g| g.id == cmd.group_id) {
            return Err(CoreError::NotFound(format!(
                "referenced monitor group {} not found",
                cmd.group_id
            )));
        }

        if let Some(existing) = guard
            .targets
            .iter_mut()
            .find(|t| t.vendor_slug == cmd.vendor_slug && t.external_pid == cmd.external_pid)
        {
            existing.group_id = cmd.group_id;
            existing.external_gid = cmd.external_gid;
            existing.name = cmd.name;
            existing.specs = cmd.specs;
            existing.order_url = order_url;
            existing.store_url = store_url;
            existing.updated_at = now;
            return Ok(existing.clone());
        }

        let created = MonitorTarget {
            id: Uuid::new_v4(),
            group_id: cmd.group_id,
            vendor_slug: cmd.vendor_slug,
            external_gid: cmd.external_gid,
            external_pid: cmd.external_pid,
            name: cmd.name,
            specs: cmd.specs,
            enabled: true,
            region_code: cmd.region_code,
            china_optimized: cmd.china_optimized,
            route_types: cmd.route_types,
            custom_tags: Vec::new(),
            stock_status: StockStatus::Unknown,
            last_stock_changed_at: None,
            restock_alert_enabled: false,
            restock_cooldown_secs: cmd
                .restock_cooldown_secs
                .unwrap_or(DEFAULT_RESTOCK_COOLDOWN_SECS)
                .max(0),
            last_restock_alert_at: None,
            last_fault_alert_at: None,
            consecutive_failures: 0,
            price_amount_cents: None,
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: String::new(),
            previous_price_amount_cents: None,
            lowest_price_amount_cents: None,
            highest_price_amount_cents: None,
            price_alert_enabled: false,
            target_price_cents: None,
            price_cooldown_secs: cmd
                .price_cooldown_secs
                .unwrap_or(DEFAULT_PRICE_COOLDOWN_SECS)
                .max(0),
            last_price_alert_at: None,
            order_url,
            custom_order_url: None,
            store_url,
            last_seen_at: None,
            created_at: now,
            updated_at: now,
        };
        guard.targets.push(created.clone());
        Ok(created)
    }

    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        let mut guard = self.state.write().await;
        let existing = guard
            .targets
            .iter_mut()
            .find(|t| t.id == target.id)
            .ok_or_else(|| {
                CoreError::NotFound(format!("monitor target {} not found", target.id))
            })?;

        existing.name.clone_from(&target.name);
        existing.specs.clone_from(&target.specs);
        existing.stock_status = target.stock_status;
        existing.last_stock_changed_at = target.last_stock_changed_at;
        existing.last_restock_alert_at = target.last_restock_alert_at;
        existing.last_fault_alert_at = target.last_fault_alert_at;
        existing.consecutive_failures = target.consecutive_failures.max(0);
        existing.price_amount_cents = target.price_amount_cents;
        existing.price_currency.clone_from(&target.price_currency);
        existing.billing_cycle.clone_from(&target.billing_cycle);
        existing.price_display.clone_from(&target.price_display);
        existing.previous_price_amount_cents = target.previous_price_amount_cents;
        existing.lowest_price_amount_cents = target.lowest_price_amount_cents;
        existing.highest_price_amount_cents = target.highest_price_amount_cents;
        existing.last_price_alert_at = target.last_price_alert_at;
        existing.order_url.clone_from(&target.order_url);
        existing.store_url.clone_from(&target.store_url);
        existing.last_seen_at = target.last_seen_at;
        existing.updated_at = Utc::now();
        Ok(())
    }

    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError> {
        let normalized = validate_update_target_cmd(&cmd)?;
        let mut guard = self.state.write().await;
        let existing = guard
            .targets
            .iter_mut()
            .find(|t| t.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("monitor target {id} not found")))?;

        if let Some(region) = normalized.region_code {
            existing.region_code = region;
        }
        if let Some(china_optimized) = normalized.china_optimized {
            existing.china_optimized = china_optimized;
        }
        if let Some(route_types) = normalized.route_types {
            existing.route_types = route_types;
        }
        if let Some(custom_tags) = normalized.custom_tags {
            existing.custom_tags = custom_tags;
        }
        if let Some(restock_alert_enabled) = normalized.restock_alert_enabled {
            existing.restock_alert_enabled = restock_alert_enabled;
        }
        if let Some(price_alert_enabled) = normalized.price_alert_enabled {
            existing.price_alert_enabled = price_alert_enabled;
        }
        if let Some(target_price_cents) = normalized.target_price_cents {
            existing.target_price_cents = target_price_cents;
        }
        if let Some(custom_order_url) = normalized.custom_order_url {
            existing.custom_order_url = custom_order_url;
        }
        if let Some(store_url) = normalized.store_url {
            existing.store_url = store_url;
        }
        if let Some(restock_cooldown_secs) = normalized.restock_cooldown_secs {
            existing.restock_cooldown_secs = restock_cooldown_secs;
        }
        if let Some(price_cooldown_secs) = normalized.price_cooldown_secs {
            existing.price_cooldown_secs = price_cooldown_secs;
        }
        if let Some(enabled) = normalized.enabled {
            existing.enabled = enabled;
        }
        existing.updated_at = Utc::now();
        Ok(existing.clone())
    }
}

#[async_trait]
impl PriceHistoryRepository for InMemoryRepositoryStore {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError> {
        if entry.price_amount_cents < 0 {
            return Err(CoreError::InvalidInput(
                "priceAmountCents must be non-negative".to_owned(),
            ));
        }
        let mut guard = self.state.write().await;
        if !guard.targets.iter().any(|t| t.id == entry.target_id) {
            return Err(CoreError::NotFound(format!(
                "monitor target {} not found",
                entry.target_id
            )));
        }
        let id = self.next_seq_id.fetch_add(1, Ordering::Relaxed);
        let rec = PriceHistoryEntry {
            id,
            target_id: entry.target_id,
            price_amount_cents: entry.price_amount_cents,
            price_currency: entry.price_currency,
            billing_cycle: entry.billing_cycle,
            price_display: entry.price_display,
            recorded_at: entry.recorded_at,
        };
        guard.price_history.push(rec.clone());
        Ok(rec)
    }

    async fn list_price_history(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<PriceHistoryEntry>, CoreError> {
        let limit = limit.clamp(1, 1000);
        let guard = self.state.read().await;
        let mut items: Vec<PriceHistoryEntry> = guard
            .price_history
            .iter()
            .filter(|e| e.target_id == target_id)
            .cloned()
            .collect();
        items.sort_by(|a, b| b.recorded_at.cmp(&a.recorded_at).then(b.id.cmp(&a.id)));
        items.truncate(limit);
        Ok(items)
    }
}

#[async_trait]
impl StockEventRepository for InMemoryRepositoryStore {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError> {
        let mut guard = self.state.write().await;
        if !guard.targets.iter().any(|t| t.id == event.target_id) {
            return Err(CoreError::NotFound(format!(
                "monitor target {} not found",
                event.target_id
            )));
        }
        let id = self.next_seq_id.fetch_add(1, Ordering::Relaxed);
        let rec = StockEvent {
            id,
            target_id: event.target_id,
            from_status: event.from_status,
            to_status: event.to_status,
            reason: event.reason,
            recorded_at: event.recorded_at,
        };
        guard.stock_events.push(rec.clone());
        Ok(rec)
    }

    async fn list_stock_events(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StockEvent>, CoreError> {
        let limit = limit.clamp(1, 1000);
        let guard = self.state.read().await;
        let mut items: Vec<StockEvent> = guard
            .stock_events
            .iter()
            .filter(|e| e.target_id == target_id)
            .cloned()
            .collect();
        items.sort_by(|a, b| b.recorded_at.cmp(&a.recorded_at).then(b.id.cmp(&a.id)));
        items.truncate(limit);
        Ok(items)
    }
}

#[async_trait]
impl PromoRepository for InMemoryRepositoryStore {
    async fn list_promos(&self) -> Result<Vec<PromoCode>, CoreError> {
        let guard = self.state.read().await;
        let mut promos = guard.promos.clone();
        promos.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(promos)
    }

    async fn list_active_promos_for_target(
        &self,
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<AggregatedPromo>, CoreError> {
        let guard = self.state.read().await;
        let mut matching: Vec<&PromoCode> = guard
            .promos
            .iter()
            .filter(|p| p.is_active_at(now))
            .filter(|p| match p.scope_type {
                PromoScopeType::Target => p.target_id == Some(target_id),
                PromoScopeType::Group => p.group_id == Some(group_id) && p.target_id.is_none(),
                PromoScopeType::Vendor => {
                    p.vendor_slug.as_deref() == Some(vendor_slug)
                        && p.group_id.is_none()
                        && p.target_id.is_none()
                }
            })
            .collect();

        matching.sort_by(|a, b| {
            let rank = |scope: PromoScopeType| match scope {
                PromoScopeType::Target => 0u8,
                PromoScopeType::Group => 1u8,
                PromoScopeType::Vendor => 2u8,
            };
            rank(a.scope_type)
                .cmp(&rank(b.scope_type))
                .then(b.created_at.cmp(&a.created_at))
        });

        Ok(matching.into_iter().map(AggregatedPromo::from).collect())
    }

    async fn create_promo(&self, cmd: CreatePromoCmd) -> Result<PromoCode, CoreError> {
        let normalized = validate_create_promo_cmd(&cmd)?;
        let mut guard = self.state.write().await;

        if let Some(group_id) = normalized.group_id {
            if !guard.groups.iter().any(|g| g.id == group_id) {
                return Err(CoreError::NotFound(format!(
                    "referenced monitor group {group_id} not found"
                )));
            }
        }
        if let Some(target_id) = normalized.target_id {
            if !guard.targets.iter().any(|t| t.id == target_id) {
                return Err(CoreError::NotFound(format!(
                    "referenced monitor target {target_id} not found"
                )));
            }
        }

        let now = Utc::now();
        let promo = PromoCode {
            id: Uuid::new_v4(),
            scope_type: normalized.scope_type,
            vendor_slug: normalized.vendor_slug,
            group_id: normalized.group_id,
            target_id: normalized.target_id,
            code: normalized.code,
            discount_label: normalized.discount_label,
            discount_type: normalized.discount_type,
            discount_value: normalized.discount_value,
            notes: normalized.notes,
            expires_at: normalized.expires_at,
            enabled: normalized.enabled,
            created_at: now,
            updated_at: now,
        };
        guard.promos.push(promo.clone());
        Ok(promo)
    }

    async fn update_promo(&self, id: Uuid, cmd: UpdatePromoCmd) -> Result<PromoCode, CoreError> {
        let normalized = validate_update_promo_cmd(&cmd)?;
        let mut guard = self.state.write().await;
        let existing = guard
            .promos
            .iter_mut()
            .find(|p| p.id == id)
            .ok_or_else(|| CoreError::NotFound(format!("promo code {id} not found")))?;

        if let Some(code) = normalized.code {
            existing.code = code;
        }
        if let Some(label) = normalized.discount_label {
            existing.discount_label = label;
        }
        if let Some(discount_type) = normalized.discount_type {
            existing.discount_type = discount_type;
        }
        if let Some(discount_value) = normalized.discount_value {
            existing.discount_value = discount_value;
        }
        if let Some(notes) = normalized.notes {
            existing.notes = notes;
        }
        if let Some(expires_at) = normalized.expires_at {
            existing.expires_at = expires_at;
        }
        if let Some(enabled) = normalized.enabled {
            existing.enabled = enabled;
        }
        existing.updated_at = Utc::now();
        Ok(existing.clone())
    }

    async fn delete_promo(&self, id: Uuid) -> Result<(), CoreError> {
        let mut guard = self.state.write().await;
        let before = guard.promos.len();
        guard.promos.retain(|p| p.id != id);
        if guard.promos.len() == before {
            return Err(CoreError::NotFound(format!("promo code {id} not found")));
        }
        Ok(())
    }
}

#[async_trait]
impl SettingsRepository for InMemoryRepositoryStore {
    async fn get_notification_setting(
        &self,
        channel_type: NotificationChannelType,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError> {
        let guard = self.state.read().await;
        Ok(guard.settings.get(&channel_type).cloned())
    }

    async fn upsert_notification_setting(
        &self,
        channel_type: NotificationChannelType,
        enabled: bool,
        config_encrypted: &str,
        config_hint: &str,
        updated_by: Option<Uuid>,
    ) -> Result<NotificationSettingsRecord, CoreError> {
        let mut guard = self.state.write().await;
        let now = Utc::now();
        let id = guard
            .settings
            .get(&channel_type)
            .map_or_else(Uuid::new_v4, |existing| existing.id);
        let record = NotificationSettingsRecord {
            id,
            channel_type,
            enabled,
            config_encrypted: config_encrypted.to_owned(),
            config_hint: config_hint.to_owned(),
            updated_by,
            updated_at: now,
        };
        guard.settings.insert(channel_type, record.clone());
        Ok(record)
    }
}

#[async_trait]
impl AuditLogRepository for InMemoryRepositoryStore {
    async fn append_audit_log(&self, entry: NewAuditLogEntry) -> Result<AuditLogEntry, CoreError> {
        let mut guard = self.state.write().await;
        let record = AuditLogEntry {
            id: Uuid::new_v4(),
            event_type: entry.event_type,
            channel_type: entry.channel_type,
            vendor_slug: entry.vendor_slug,
            group_id: entry.group_id,
            target_id: entry.target_id,
            actor_sub: entry.actor_sub,
            recipient_summary: entry.recipient_summary,
            status: entry.status,
            message: entry.message,
            metadata: entry.metadata,
            created_at: Utc::now(),
        };
        guard.audit_logs.push(record.clone());
        Ok(record)
    }

    async fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>, CoreError> {
        let limit = limit.clamp(1, 1000);
        let guard = self.state.read().await;
        let mut logs = guard.audit_logs.clone();
        logs.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        logs.truncate(limit);
        Ok(logs)
    }
}

#[async_trait]
impl UserRepository for InMemoryRepositoryStore {
    async fn upsert_user(&self, cmd: UpsertUserCmd) -> Result<UserRecord, CoreError> {
        let sub = cmd.oidc_sub.trim();
        if sub.is_empty() {
            return Err(CoreError::InvalidInput(
                "oidcSub cannot be empty".to_owned(),
            ));
        }
        let now = Utc::now();
        let mut guard = self.state.write().await;
        if let Some(&user_id) = guard.users_by_sub.get(sub) {
            if let Some(existing) = guard.users_by_id.get_mut(&user_id) {
                existing.email = cmd.email;
                existing.display_name = cmd.display_name;
                existing.role = cmd.role;
                existing.last_login_at = Some(now);
                return Ok(existing.clone());
            }
        }
        let record = UserRecord {
            id: Uuid::new_v4(),
            oidc_sub: sub.to_owned(),
            email: cmd.email,
            display_name: cmd.display_name,
            role: cmd.role,
            created_at: now,
            last_login_at: Some(now),
        };
        guard
            .users_by_sub
            .insert(record.oidc_sub.clone(), record.id);
        guard.users_by_id.insert(record.id, record.clone());
        Ok(record)
    }

    async fn get_user_by_id(&self, id: Uuid) -> Result<Option<UserRecord>, CoreError> {
        let guard = self.state.read().await;
        Ok(guard.users_by_id.get(&id).cloned())
    }

    async fn get_user_by_sub(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        let guard = self.state.read().await;
        let user = guard
            .users_by_sub
            .get(oidc_sub)
            .and_then(|id| guard.users_by_id.get(id))
            .cloned();
        Ok(user)
    }
}
