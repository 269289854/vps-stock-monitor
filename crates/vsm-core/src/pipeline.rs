//! Template Method pipeline orchestrating group probing over the Redis DB 5
//! Write-Behind hot path (zero direct PostgreSQL writes during `execute()`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::adapter::VendorRegistry;
use crate::cache::InMemoryWriteBehindStore;
use crate::constants::{
    DEFAULT_HTTP_TIMEOUT_SECS, DEFAULT_PRICE_COOLDOWN_SECS, DEFAULT_RESTOCK_COOLDOWN_SECS,
    FAULT_ALERT_CONSECUTIVE_FAILURES,
};
use crate::decorators::{build_resilient_fetcher, GroupFetcher};
use crate::domain::{
    GroupProbeOutcome, MonitorGroup, MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry,
    NewStockEvent, NotificationChannelType, ParsedProduct, StockStatus, TargetFilterQuery,
};
use crate::error::CoreError;
use crate::events::{
    GroupSyncedPayload, HeartbeatPayload, MonitorEvent, MonitorEventBus, PriceChangedPayload,
    ProbeFailedPayload, ProbeRecoveredPayload, StockChangedPayload,
};
use crate::state_machine::{StateTransitionEngine, TransitionAction};
use crate::traits::{
    GroupCache, GroupRepository, PriceHistoryRepository, PromoRepository, StockEventRepository,
    TargetRepository, VendorAdapter, WriteBehindStore,
};

/// Tuning parameters for `GroupProbePipeline` resilience decorators and cache TTLs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PipelineConfig {
    pub fetch_timeout: Duration,
    pub max_retries: u32,
    pub retry_base_delay: Duration,
    pub circuit_failure_threshold: u32,
    pub circuit_open_duration: Duration,
    pub hash_cache_ttl: Duration,
    pub singleflight_ttl: Duration,
    pub fault_alert_threshold: i32,
    pub default_restock_cooldown_secs: i32,
    pub default_price_cooldown_secs: i32,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            fetch_timeout: Duration::from_secs(DEFAULT_HTTP_TIMEOUT_SECS),
            max_retries: 2,
            retry_base_delay: Duration::from_millis(250),
            circuit_failure_threshold: 5,
            circuit_open_duration: Duration::from_secs(30),
            hash_cache_ttl: Duration::from_secs(3600),
            singleflight_ttl: Duration::from_secs(30),
            fault_alert_threshold: FAULT_ALERT_CONSECUTIVE_FAILURES,
            default_restock_cooldown_secs: DEFAULT_RESTOCK_COOLDOWN_SECS,
            default_price_cooldown_secs: DEFAULT_PRICE_COOLDOWN_SECS,
        }
    }
}

/// Template Method pipeline coordinating singleflight, resilient fetch, SHA-256
/// fast path, on-demand parsing, state machine convergence, Write-Behind buffering,
/// and real-time `MonitorEventBus` broadcasting.
pub struct GroupProbePipeline {
    pub registry: Arc<VendorRegistry>,
    pub cache: Arc<dyn GroupCache>,
    pub groups: Arc<dyn GroupRepository>,
    pub targets: Arc<dyn TargetRepository>,
    pub price_history: Arc<dyn PriceHistoryRepository>,
    pub stock_events: Arc<dyn StockEventRepository>,
    pub promos: Arc<dyn PromoRepository>,
    pub event_bus: Arc<MonitorEventBus>,
    write_behind: Arc<dyn WriteBehindStore>,
    config: PipelineConfig,
    fetchers: Mutex<HashMap<String, Arc<dyn GroupFetcher>>>,
}

impl GroupProbePipeline {
    /// Constructs a `GroupProbePipeline` preserving the 8-argument M0 signature.
    /// Defaults `write_behind` to an `InMemoryWriteBehindStore` so even M0 callers
    /// perform zero direct PostgreSQL writes on the probe hot path.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn new(
        registry: Arc<VendorRegistry>,
        cache: Arc<dyn GroupCache>,
        groups: Arc<dyn GroupRepository>,
        targets: Arc<dyn TargetRepository>,
        price_history: Arc<dyn PriceHistoryRepository>,
        stock_events: Arc<dyn StockEventRepository>,
        promos: Arc<dyn PromoRepository>,
        event_bus: Arc<MonitorEventBus>,
    ) -> Self {
        Self {
            registry,
            cache,
            groups,
            targets,
            price_history,
            stock_events,
            promos,
            event_bus,
            write_behind: Arc::new(InMemoryWriteBehindStore::new()),
            config: PipelineConfig::default(),
            fetchers: Mutex::new(HashMap::new()),
        }
    }

    /// Attaches a Redis-backed (or custom) `WriteBehindStore`.
    #[must_use]
    pub fn with_write_behind(mut self, write_behind: Arc<dyn WriteBehindStore>) -> Self {
        self.write_behind = write_behind;
        self
    }

    /// Overrides the resilience/cache `PipelineConfig`.
    #[must_use]
    pub fn with_config(mut self, config: PipelineConfig) -> Self {
        self.config = config;
        self
    }

    /// Returns a reference to the configured `WriteBehindStore`.
    #[must_use]
    pub fn write_behind(&self) -> &Arc<dyn WriteBehindStore> {
        &self.write_behind
    }

    /// Executes the probe pipeline for `(vendor_slug, external_gid)` with zero
    /// direct PostgreSQL writes on the hot path.
    pub async fn execute(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<GroupProbeOutcome, CoreError> {
        let adapter = self.registry.resolve(vendor_slug)?;
        let group = self
            .resolve_group_hot_or_pg(vendor_slug, external_gid)
            .await?;

        let lock_key = format!("singleflight:{vendor_slug}:{external_gid}");
        let acquired = self
            .cache
            .acquire_singleflight_lock(&lock_key, self.config.singleflight_ttl)
            .await?;
        if !acquired {
            return Ok(GroupProbeOutcome::Unchanged);
        }

        let outcome = self.execute_locked(adapter, &group).await;

        if let Err(err) = self.cache.release_singleflight_lock(&lock_key).await {
            tracing::warn!(
                key = %lock_key,
                error = %err,
                "failed to release singleflight lock"
            );
        }

        outcome
    }

    async fn resolve_group_hot_or_pg(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<MonitorGroup, CoreError> {
        let hot_groups = self.write_behind.list_groups_hot().await?;
        if let Some(found) = hot_groups
            .into_iter()
            .find(|g| g.vendor_slug == vendor_slug && g.external_gid == external_gid)
        {
            return Ok(found);
        }

        // Read-only PG cold-miss fallback; never writes to PG.
        self.groups
            .get_group_by_vendor_gid(vendor_slug, external_gid)
            .await?
            .ok_or_else(|| {
                CoreError::NotFound(format!(
                    "monitor group '{vendor_slug}:{external_gid}' not found"
                ))
            })
    }

    async fn list_targets_hot_or_pg(
        &self,
        group: &MonitorGroup,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let hot_targets = self
            .write_behind
            .list_targets_hot(&TargetFilterQuery {
                group_id: Some(group.id),
                ..TargetFilterQuery::default()
            })
            .await?;
        if !hot_targets.is_empty() {
            return Ok(hot_targets);
        }

        // Read-only PG cold-miss fallback; never writes to PG.
        self.targets.list_targets_in_group(group.id).await
    }

    async fn get_or_create_fetcher(
        &self,
        vendor_slug: &str,
        adapter: Arc<dyn VendorAdapter>,
    ) -> Arc<dyn GroupFetcher> {
        let mut guard = self.fetchers.lock().await;
        if let Some(existing) = guard.get(vendor_slug) {
            return Arc::clone(existing);
        }
        let fetcher = build_resilient_fetcher(
            adapter,
            self.config.fetch_timeout,
            self.config.max_retries,
            self.config.retry_base_delay,
            self.config.circuit_failure_threshold,
            self.config.circuit_open_duration,
        );
        guard.insert(vendor_slug.to_owned(), Arc::clone(&fetcher));
        fetcher
    }

    async fn execute_locked(
        &self,
        adapter: Arc<dyn VendorAdapter>,
        group: &MonitorGroup,
    ) -> Result<GroupProbeOutcome, CoreError> {
        let now = Utc::now();
        let fetcher = self
            .get_or_create_fetcher(&group.vendor_slug, Arc::clone(&adapter))
            .await;

        let payload = match fetcher.fetch_group(&group.external_gid).await {
            Ok(p) => p,
            Err(err) => {
                return self
                    .handle_probe_failure(group, &err.to_string(), now)
                    .await;
            }
        };

        let cached_hash = self
            .cache
            .get_group_hash(&group.vendor_slug, &group.external_gid)
            .await
            .unwrap_or(None)
            .or_else(|| group.last_hash.clone());

        if cached_hash.as_deref() == Some(payload.sha256_hex.as_str())
            && group.consecutive_failures == 0
        {
            let mut updated_group = group.clone();
            updated_group.last_probed_at = Some(now);
            updated_group.updated_at = now;
            self.write_behind.upsert_group_hot(&updated_group).await?;

            if let Err(err) = self
                .cache
                .set_group_hash(
                    &group.vendor_slug,
                    &group.external_gid,
                    &payload.sha256_hex,
                    self.config.hash_cache_ttl,
                )
                .await
            {
                tracing::warn!(error = %err, "failed to refresh group hash TTL");
            }

            let _ = self.event_bus.publish(MonitorEvent::heartbeat(
                &group.vendor_slug,
                Some(group.id),
                &HeartbeatPayload {
                    external_gid: group.external_gid.clone(),
                    sha256_hex: payload.sha256_hex,
                },
                now,
            ));

            return Ok(GroupProbeOutcome::Unchanged);
        }

        let html_fragment = match std::str::from_utf8(&payload.bytes) {
            Ok(s) => s,
            Err(err) => {
                return self
                    .handle_probe_failure(
                        group,
                        &format!("upstream response is not valid UTF-8: {err}"),
                        now,
                    )
                    .await;
            }
        };

        let parsed = match adapter.parse_group(&group.external_gid, html_fragment) {
            Ok(items) => items,
            Err(err) => {
                return self
                    .handle_probe_failure(group, &err.to_string(), now)
                    .await;
            }
        };

        let existing = self.list_targets_hot_or_pg(group).await?;
        let mut by_pid: HashMap<String, MonitorTarget> = existing
            .into_iter()
            .map(|t| (t.external_pid.clone(), t))
            .collect();

        let fault_threshold = self.config.fault_alert_threshold.max(1);
        let mut updated_targets = Vec::with_capacity(parsed.len());
        let mut base_store_urls: HashMap<Uuid, String> = HashMap::with_capacity(parsed.len());
        let mut pending_stock_events = Vec::new();
        let mut pending_price_history = Vec::new();
        let mut pending_audit_logs = Vec::new();
        let mut events_to_publish = Vec::new();
        let mut transitions = 0usize;
        let mut any_recovered = false;

        for product in &parsed {
            let base_target = by_pid.remove(&product.external_pid).unwrap_or_else(|| {
                build_new_target(
                    group,
                    product,
                    now,
                    self.config.default_restock_cooldown_secs.max(0),
                    self.config.default_price_cooldown_secs.max(0),
                )
            });
            base_store_urls.insert(base_target.id, base_target.store_url.clone());

            let out = StateTransitionEngine::evaluate_with_fault_threshold(
                &base_target,
                product,
                now,
                fault_threshold,
            );
            let next_target = out.next_target;

            let mut restock_alert = false;
            let mut price_alert = false;
            let mut recovered = false;
            let mut stock_event_entry: Option<NewStockEvent> = None;
            let mut price_entry: Option<NewPriceHistoryEntry> = None;

            for action in out.actions {
                match action {
                    TransitionAction::AppendStockEvent(ev) => {
                        transitions = transitions.saturating_add(1);
                        stock_event_entry = Some(ev.clone());
                        pending_stock_events.push(ev);
                    }
                    TransitionAction::AppendPriceHistory(entry) => {
                        transitions = transitions.saturating_add(1);
                        price_entry = Some(entry.clone());
                        pending_price_history.push(entry);
                    }
                    TransitionAction::EmitRestockAlert { .. } => {
                        restock_alert = true;
                    }
                    TransitionAction::EmitRestockCooldownSuppressed {
                        target_id,
                        cooldown_secs,
                    } => {
                        pending_audit_logs.push(NewAuditLogEntry {
                            event_type: "restock_cooldown_suppressed".to_owned(),
                            channel_type: Some(NotificationChannelType::Smtp),
                            vendor_slug: Some(group.vendor_slug.clone()),
                            group_id: Some(group.id),
                            target_id: Some(target_id),
                            actor_sub: None,
                            recipient_summary: None,
                            status: "suppressed".to_owned(),
                            message: Some(format!(
                                "Restock alert suppressed by cooldown ({cooldown_secs}s)"
                            )),
                            metadata: serde_json::json!({
                                "externalPid": next_target.external_pid,
                                "cooldownSecs": cooldown_secs,
                            }),
                        });
                    }
                    TransitionAction::EmitPriceDropAlert { .. } => {
                        price_alert = true;
                    }
                    TransitionAction::EmitRecovery { .. } => {
                        recovered = true;
                        any_recovered = true;
                    }
                    TransitionAction::EmitFaultAlert { .. } => {}
                }
            }

            if let Some(ev) = stock_event_entry {
                events_to_publish.push(MonitorEvent::stock_changed(
                    &group.vendor_slug,
                    group.id,
                    &StockChangedPayload {
                        target_id: next_target.id,
                        target_name: next_target.name.clone(),
                        from_status: ev.from_status,
                        to_status: ev.to_status,
                        should_alert: restock_alert,
                        cooldown_secs: next_target.restock_cooldown_secs,
                    },
                    now,
                ));
            }

            if let Some(entry) = price_entry {
                events_to_publish.push(MonitorEvent::price_changed(
                    &group.vendor_slug,
                    group.id,
                    &PriceChangedPayload {
                        target_id: next_target.id,
                        target_name: next_target.name.clone(),
                        previous_cents: base_target.price_amount_cents,
                        current_cents: entry.price_amount_cents,
                        price_currency: entry.price_currency,
                        billing_cycle: entry.billing_cycle,
                        price_display: entry.price_display,
                        should_alert: price_alert,
                        cooldown_secs: next_target.price_cooldown_secs,
                    },
                    now,
                ));
            }

            if recovered {
                events_to_publish.push(MonitorEvent::probe_recovered(
                    &group.vendor_slug,
                    group.id,
                    Some(next_target.id),
                    &ProbeRecoveredPayload {
                        external_gid: group.external_gid.clone(),
                        consecutive_failures_before: base_target.consecutive_failures,
                    },
                    now,
                ));
            }

            updated_targets.push(next_target);
        }

        if group.consecutive_failures >= fault_threshold && !any_recovered {
            events_to_publish.push(MonitorEvent::probe_recovered(
                &group.vendor_slug,
                group.id,
                None,
                &ProbeRecoveredPayload {
                    external_gid: group.external_gid.clone(),
                    consecutive_failures_before: group.consecutive_failures,
                },
                now,
            ));
        }

        if any_recovered || group.consecutive_failures >= fault_threshold {
            let fault_cooldown_key = format!("cooldown:fault:{}", group.id);
            if let Err(err) = self.cache.clear_cooldown(&fault_cooldown_key).await {
                tracing::warn!(error = %err, key = %fault_cooldown_key, "failed to clear fault cooldown on recovery");
            }
        }

        let mut updated_group = group.clone();
        updated_group.last_hash = Some(payload.sha256_hex.clone());
        updated_group.last_probed_at = Some(now);
        updated_group.consecutive_failures = 0;
        updated_group.last_error = None;
        updated_group.updated_at = now;

        // Re-read latest hot targets right before persisting so concurrent PATCH edits
        // overlapping fetch/parse are preserved in WriteBehindStore.
        if let Ok(latest_hot) = self
            .write_behind
            .list_targets_hot(&TargetFilterQuery {
                group_id: Some(group.id),
                ..TargetFilterQuery::default()
            })
            .await
        {
            let latest_by_id: HashMap<Uuid, MonitorTarget> =
                latest_hot.into_iter().map(|t| (t.id, t)).collect();
            for target in &mut updated_targets {
                if let Some(hot) = latest_by_id.get(&target.id) {
                    let store_url_changed = base_store_urls
                        .get(&target.id)
                        .is_some_and(|orig| &hot.store_url != orig);
                    target.apply_user_editable_fields(hot, store_url_changed);
                }
            }
        }

        let mut audit_logs = pending_audit_logs;
        if transitions > 0 || group.consecutive_failures > 0 {
            audit_logs.push(NewAuditLogEntry {
                event_type: "probe_synced".to_owned(),
                channel_type: None,
                vendor_slug: Some(group.vendor_slug.clone()),
                group_id: Some(group.id),
                target_id: None,
                actor_sub: None,
                recipient_summary: None,
                status: "ok".to_owned(),
                message: Some(format!(
                    "parsed {} plans ({} transitions)",
                    parsed.len(),
                    transitions
                )),
                metadata: serde_json::json!({
                    "externalGid": group.external_gid,
                    "parsedCount": parsed.len(),
                    "transitions": transitions,
                }),
            });
        }

        self.write_behind
            .record_probe_write_behind(
                &updated_group,
                &updated_targets,
                &pending_stock_events,
                &pending_price_history,
                &audit_logs,
            )
            .await?;

        if let Err(err) = self
            .cache
            .set_group_hash(
                &group.vendor_slug,
                &group.external_gid,
                &payload.sha256_hex,
                self.config.hash_cache_ttl,
            )
            .await
        {
            tracing::warn!(error = %err, "failed to store group hash in cache");
        }

        for ev in events_to_publish {
            let _ = self.event_bus.publish(ev);
        }
        let _ = self.event_bus.publish(MonitorEvent::group_synced(
            &group.vendor_slug,
            group.id,
            &GroupSyncedPayload {
                external_gid: group.external_gid.clone(),
                parsed_count: parsed.len(),
                transitions,
            },
            now,
        ));

        Ok(GroupProbeOutcome::Updated {
            parsed_count: parsed.len(),
            transitions,
        })
    }

    async fn handle_probe_failure(
        &self,
        group: &MonitorGroup,
        err_msg: &str,
        now: DateTime<Utc>,
    ) -> Result<GroupProbeOutcome, CoreError> {
        let fault_threshold = self.config.fault_alert_threshold.max(1);
        let next_group_failures = group.consecutive_failures.saturating_add(1);
        let mut updated_group = group.clone();
        updated_group.last_probed_at = Some(now);
        updated_group.consecutive_failures = next_group_failures;
        updated_group.last_error = Some(err_msg.to_owned());
        updated_group.updated_at = now;

        let targets = self.list_targets_hot_or_pg(group).await?;
        let mut updated_targets = Vec::with_capacity(targets.len());
        let mut fault_alert_triggered = false;
        let mut first_target_id = None;

        for target in &targets {
            if first_target_id.is_none() {
                first_target_id = Some(target.id);
            }
            let out = StateTransitionEngine::evaluate_failure_with_threshold(
                target,
                err_msg,
                now,
                fault_threshold,
            );
            if out
                .actions
                .iter()
                .any(|a| matches!(a, TransitionAction::EmitFaultAlert { .. }))
            {
                fault_alert_triggered = true;
            }
            updated_targets.push(out.next_target);
        }

        if targets.is_empty()
            && group.consecutive_failures < fault_threshold
            && next_group_failures >= fault_threshold
        {
            fault_alert_triggered = true;
        }

        let audit_entry = NewAuditLogEntry {
            event_type: "probe_failed".to_owned(),
            channel_type: None,
            vendor_slug: Some(group.vendor_slug.clone()),
            group_id: Some(group.id),
            target_id: first_target_id,
            actor_sub: None,
            recipient_summary: None,
            status: "failed".to_owned(),
            message: Some(err_msg.to_owned()),
            metadata: serde_json::json!({
                "externalGid": group.external_gid,
                "consecutiveFailures": next_group_failures,
            }),
        };

        self.write_behind
            .record_probe_write_behind(&updated_group, &updated_targets, &[], &[], &[audit_entry])
            .await?;

        let _ = self.event_bus.publish(MonitorEvent::probe_failed(
            &group.vendor_slug,
            group.id,
            first_target_id,
            &ProbeFailedPayload {
                external_gid: group.external_gid.clone(),
                group_name: group.name.clone(),
                consecutive_failures: next_group_failures,
                error: err_msg.to_owned(),
                should_alert: fault_alert_triggered,
                cooldown_secs: self.config.default_restock_cooldown_secs.max(0),
            },
            now,
        ));

        Ok(GroupProbeOutcome::Failed {
            consecutive_failures: next_group_failures,
            error: err_msg.to_owned(),
        })
    }
}

fn build_new_target(
    group: &MonitorGroup,
    product: &ParsedProduct,
    now: DateTime<Utc>,
    restock_cooldown_secs: i32,
    price_cooldown_secs: i32,
) -> MonitorTarget {
    MonitorTarget {
        id: Uuid::new_v4(),
        group_id: group.id,
        vendor_slug: group.vendor_slug.clone(),
        external_gid: group.external_gid.clone(),
        external_pid: product.external_pid.clone(),
        name: product.name.clone(),
        specs: product.specs.clone(),
        enabled: true,
        region_code: group.region_code.clone(),
        china_optimized: group.china_optimized,
        route_types: group.route_types.clone(),
        custom_tags: Vec::new(),
        stock_status: StockStatus::Unknown,
        last_stock_changed_at: None,
        restock_alert_enabled: false,
        restock_cooldown_secs,
        last_restock_alert_at: None,
        last_fault_alert_at: None,
        consecutive_failures: 0,
        price_amount_cents: None,
        price_currency: product.price_currency.clone(),
        billing_cycle: product.billing_cycle.clone(),
        price_display: String::new(),
        previous_price_amount_cents: None,
        lowest_price_amount_cents: None,
        highest_price_amount_cents: None,
        price_alert_enabled: false,
        target_price_cents: None,
        price_cooldown_secs,
        last_price_alert_at: None,
        order_url: product.order_url.clone(),
        custom_order_url: None,
        store_url: product.store_url.clone(),
        last_seen_at: None,
        created_at: now,
        updated_at: now,
    }
}
