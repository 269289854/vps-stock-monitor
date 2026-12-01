//! PostgreSQL repository store backed by `sqlx::PgPool` (`PG_MAX_CONNECTIONS=2` default,
//! `test_before_acquire(true)`), embedded migrations, and single-transaction `UNNEST`
//! write-behind batch flushing.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use uuid::Uuid;
use vsm_core::constants::{DEFAULT_PRICE_COOLDOWN_SECS, DEFAULT_RESTOCK_COOLDOWN_SECS};
use vsm_core::domain::{
    AggregatedPromo, AuditLogEntry, CreatePromoCmd, GroupHeartbeatUpdate, MonitorGroup,
    MonitorTarget, NewAuditLogEntry, NewPriceHistoryEntry, NewStockEvent, NotificationChannelType,
    NotificationSettingsRecord, PriceHistoryEntry, PromoCode, PromoDiscountType, PromoScopeType,
    RouteType, StockEvent, StockStatus, TargetFilterQuery, UpdatePromoCmd, UpdateTargetCmd,
    UpsertGroupCmd, UpsertTargetCmd, UpsertUserCmd, UserRecord,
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

const MIGRATION_0001_SQL: &str = include_str!("../../../../migrations/0001_init.sql");
const MIGRATION_0002_SQL: &str = include_str!("../../../../migrations/0002_alert_defaults.sql");
const MIGRATION_0003_SQL: &str = include_str!("../../../../migrations/0003_promo_discounts.sql");

#[derive(Debug)]
struct EmbeddedMigrations;

impl sqlx::migrate::MigrationSource<'static> for EmbeddedMigrations {
    fn resolve(
        self,
    ) -> futures::future::BoxFuture<
        'static,
        Result<Vec<sqlx::migrate::Migration>, sqlx::error::BoxDynError>,
    > {
        Box::pin(async move {
            Ok(vec![
                sqlx::migrate::Migration::new(
                    1,
                    std::borrow::Cow::Borrowed("init"),
                    sqlx::migrate::MigrationType::Simple,
                    std::borrow::Cow::Borrowed(MIGRATION_0001_SQL),
                    false,
                ),
                sqlx::migrate::Migration::new(
                    2,
                    std::borrow::Cow::Borrowed("alert_defaults"),
                    sqlx::migrate::MigrationType::Simple,
                    std::borrow::Cow::Borrowed(MIGRATION_0002_SQL),
                    false,
                ),
                sqlx::migrate::Migration::new(
                    3,
                    std::borrow::Cow::Borrowed("promo_discounts"),
                    sqlx::migrate::MigrationType::Simple,
                    std::borrow::Cow::Borrowed(MIGRATION_0003_SQL),
                    false,
                ),
            ])
        })
    }
}

/// Creates a bounded `sqlx::PgPool` with `test_before_acquire(true)` for shared remote PG.
pub async fn connect_pg_pool(
    database_url: &str,
    max_connections: u32,
) -> Result<PgPool, CoreError> {
    PgPoolOptions::new()
        .max_connections(max_connections.max(1))
        .test_before_acquire(true)
        .connect(database_url)
        .await
        .map_err(|err| CoreError::Database(format!("failed to connect to PostgreSQL: {err}")))
}

/// Runs compile-time embedded SQLx migrations (`migrations/0001_init.sql`).
pub async fn run_migrations(pool: &PgPool) -> Result<(), CoreError> {
    let migrator = sqlx::migrate::Migrator::new(EmbeddedMigrations)
        .await
        .map_err(|err| {
            CoreError::Database(format!("failed to load PostgreSQL migrations: {err}"))
        })?;
    migrator
        .run(pool)
        .await
        .map_err(|err| CoreError::Database(format!("failed to run PostgreSQL migrations: {err}")))
}

/// Summary of rows flushed to PostgreSQL in a single write-behind batch transaction.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PgFlushOutcome {
    pub groups_flushed: usize,
    pub targets_flushed: usize,
    pub stock_events_flushed: usize,
    pub price_history_flushed: usize,
    pub audit_logs_flushed: usize,
}

/// PostgreSQL-backed implementation of all 8 `vsm-core` repository traits.
#[derive(Clone)]
pub struct PgRepositoryStore {
    pool: PgPool,
}

impl PgRepositoryStore {
    /// Constructs a new `PgRepositoryStore` sharing `pool`.
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns a reference to the underlying `PgPool`.
    #[must_use]
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Wraps this store into a `Repositories` trait bundle.
    #[must_use]
    pub fn into_repositories(self) -> Repositories {
        let store = std::sync::Arc::new(self);
        Repositories {
            groups: std::sync::Arc::clone(&store) as std::sync::Arc<dyn GroupRepository>,
            targets: std::sync::Arc::clone(&store) as std::sync::Arc<dyn TargetRepository>,
            price_history: std::sync::Arc::clone(&store)
                as std::sync::Arc<dyn PriceHistoryRepository>,
            stock_events: std::sync::Arc::clone(&store) as std::sync::Arc<dyn StockEventRepository>,
            promos: std::sync::Arc::clone(&store) as std::sync::Arc<dyn PromoRepository>,
            settings: std::sync::Arc::clone(&store) as std::sync::Arc<dyn SettingsRepository>,
            audit_logs: std::sync::Arc::clone(&store) as std::sync::Arc<dyn AuditLogRepository>,
            users: store as std::sync::Arc<dyn UserRepository>,
        }
    }

    /// Flushes a popped write-behind batch inside a **single PostgreSQL transaction**
    /// using `UNNEST` batch operations. Returns `Ok(PgFlushOutcome)` with zero PG
    /// queries executed if all slices are empty.
    pub async fn flush_write_behind_batch(
        &self,
        groups: &[MonitorGroup],
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<PgFlushOutcome, CoreError> {
        if groups.is_empty()
            && targets.is_empty()
            && stock_events.is_empty()
            && price_history.is_empty()
            && audit_logs.is_empty()
        {
            return Ok(PgFlushOutcome::default());
        }

        let mut tx =
            self.pool.begin().await.map_err(|err| {
                CoreError::Database(format!("failed to begin PG flush tx: {err}"))
            })?;

        if !groups.is_empty() {
            flush_groups_tx(&mut tx, groups).await?;
        }
        if !targets.is_empty() {
            flush_targets_tx(&mut tx, targets).await?;
        }
        if !stock_events.is_empty() {
            flush_stock_events_tx(&mut tx, stock_events).await?;
        }
        if !price_history.is_empty() {
            flush_price_history_tx(&mut tx, price_history).await?;
        }
        if !audit_logs.is_empty() {
            flush_audit_logs_tx(&mut tx, audit_logs).await?;
        }

        tx.commit()
            .await
            .map_err(|err| CoreError::Database(format!("failed to commit PG flush tx: {err}")))?;

        Ok(PgFlushOutcome {
            groups_flushed: groups.len(),
            targets_flushed: targets.len(),
            stock_events_flushed: stock_events.len(),
            price_history_flushed: price_history.len(),
            audit_logs_flushed: audit_logs.len(),
        })
    }
}

async fn flush_groups_tx(
    tx: &mut Transaction<'_, Postgres>,
    groups: &[MonitorGroup],
) -> Result<(), CoreError> {
    let mut ids = Vec::with_capacity(groups.len());
    let mut vendor_slugs = Vec::with_capacity(groups.len());
    let mut external_gids = Vec::with_capacity(groups.len());
    let mut names = Vec::with_capacity(groups.len());
    let mut icon_urls = Vec::with_capacity(groups.len());
    let mut region_codes = Vec::with_capacity(groups.len());
    let mut china_optimized = Vec::with_capacity(groups.len());
    let mut route_types_json = Vec::with_capacity(groups.len());
    let mut enabled = Vec::with_capacity(groups.len());
    let mut poll_interval_secs = Vec::with_capacity(groups.len());
    let mut last_hashes = Vec::with_capacity(groups.len());
    let mut last_probed_at = Vec::with_capacity(groups.len());
    let mut last_checkpoint_at = Vec::with_capacity(groups.len());
    let mut consecutive_failures = Vec::with_capacity(groups.len());
    let mut last_errors = Vec::with_capacity(groups.len());
    let mut created_at = Vec::with_capacity(groups.len());
    let mut updated_at = Vec::with_capacity(groups.len());

    for g in groups {
        ids.push(g.id);
        vendor_slugs.push(g.vendor_slug.as_str());
        external_gids.push(g.external_gid.as_str());
        names.push(g.name.as_str());
        icon_urls.push(g.icon_url.as_deref());
        region_codes.push(g.region_code.as_str());
        china_optimized.push(g.china_optimized);
        let rt_strings: Vec<&str> = g.route_types.iter().map(|r| r.as_str()).collect();
        route_types_json.push(
            serde_json::to_string(&rt_strings)
                .map_err(|e| CoreError::Internal(format!("route_types serialize failed: {e}")))?,
        );
        enabled.push(g.enabled);
        poll_interval_secs.push(g.poll_interval_secs.max(1));
        last_hashes.push(g.last_hash.as_deref());
        last_probed_at.push(g.last_probed_at);
        last_checkpoint_at.push(g.last_checkpoint_at);
        consecutive_failures.push(g.consecutive_failures.max(0));
        last_errors.push(g.last_error.as_deref());
        created_at.push(g.created_at);
        updated_at.push(g.updated_at);
    }

    sqlx::query(
        r#"
        INSERT INTO monitor_groups (
            id, vendor_slug, external_gid, name, icon_url, region_code,
            china_optimized, route_types, enabled, poll_interval_secs,
            last_hash, last_probed_at, last_checkpoint_at, consecutive_failures,
            last_error, created_at, updated_at
        )
        SELECT
            u.id, u.vendor_slug, u.external_gid, u.name, u.icon_url, u.region_code,
            u.china_optimized,
            ARRAY(SELECT jsonb_array_elements_text(u.route_types_json::jsonb)),
            u.enabled, u.poll_interval_secs,
            u.last_hash, u.last_probed_at, u.last_checkpoint_at, u.consecutive_failures,
            u.last_error, u.created_at, u.updated_at
        FROM UNNEST(
            $1::uuid[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[],
            $7::bool[], $8::text[], $9::bool[], $10::int4[],
            $11::text[], $12::timestamptz[], $13::timestamptz[], $14::int4[],
            $15::text[], $16::timestamptz[], $17::timestamptz[]
        ) AS u(
            id, vendor_slug, external_gid, name, icon_url, region_code,
            china_optimized, route_types_json, enabled, poll_interval_secs,
            last_hash, last_probed_at, last_checkpoint_at, consecutive_failures,
            last_error, created_at, updated_at
        )
        ON CONFLICT (vendor_slug, external_gid) DO UPDATE SET
            name = EXCLUDED.name,
            icon_url = COALESCE(EXCLUDED.icon_url, monitor_groups.icon_url),
            last_hash = EXCLUDED.last_hash,
            last_probed_at = EXCLUDED.last_probed_at,
            last_checkpoint_at = COALESCE(EXCLUDED.last_checkpoint_at, monitor_groups.last_checkpoint_at),
            consecutive_failures = EXCLUDED.consecutive_failures,
            last_error = EXCLUDED.last_error,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(&ids)
    .bind(&vendor_slugs)
    .bind(&external_gids)
    .bind(&names)
    .bind(&icon_urls)
    .bind(&region_codes)
    .bind(&china_optimized)
    .bind(&route_types_json)
    .bind(&enabled)
    .bind(&poll_interval_secs)
    .bind(&last_hashes)
    .bind(&last_probed_at)
    .bind(&last_checkpoint_at)
    .bind(&consecutive_failures)
    .bind(&last_errors)
    .bind(&created_at)
    .bind(&updated_at)
    .execute(&mut **tx)
    .await
    .map_err(map_pg_err)?;

    Ok(())
}

async fn flush_targets_tx(
    tx: &mut Transaction<'_, Postgres>,
    targets: &[MonitorTarget],
) -> Result<(), CoreError> {
    let mut ids = Vec::with_capacity(targets.len());
    let mut group_ids = Vec::with_capacity(targets.len());
    let mut vendor_slugs = Vec::with_capacity(targets.len());
    let mut external_gids = Vec::with_capacity(targets.len());
    let mut external_pids = Vec::with_capacity(targets.len());
    let mut names = Vec::with_capacity(targets.len());
    let mut specs_json = Vec::with_capacity(targets.len());
    let mut enabled = Vec::with_capacity(targets.len());
    let mut region_codes = Vec::with_capacity(targets.len());
    let mut china_optimized = Vec::with_capacity(targets.len());
    let mut route_types_json = Vec::with_capacity(targets.len());
    let mut custom_tags_json = Vec::with_capacity(targets.len());
    let mut stock_statuses = Vec::with_capacity(targets.len());
    let mut last_stock_changed_at = Vec::with_capacity(targets.len());
    let mut restock_alert_enabled = Vec::with_capacity(targets.len());
    let mut restock_cooldown_secs = Vec::with_capacity(targets.len());
    let mut last_restock_alert_at = Vec::with_capacity(targets.len());
    let mut last_fault_alert_at = Vec::with_capacity(targets.len());
    let mut consecutive_failures = Vec::with_capacity(targets.len());
    let mut price_amount_cents = Vec::with_capacity(targets.len());
    let mut price_currency = Vec::with_capacity(targets.len());
    let mut billing_cycle = Vec::with_capacity(targets.len());
    let mut price_display = Vec::with_capacity(targets.len());
    let mut previous_price_amount_cents = Vec::with_capacity(targets.len());
    let mut lowest_price_amount_cents = Vec::with_capacity(targets.len());
    let mut highest_price_amount_cents = Vec::with_capacity(targets.len());
    let mut price_alert_enabled = Vec::with_capacity(targets.len());
    let mut target_price_cents = Vec::with_capacity(targets.len());
    let mut price_cooldown_secs = Vec::with_capacity(targets.len());
    let mut last_price_alert_at = Vec::with_capacity(targets.len());
    let mut order_urls = Vec::with_capacity(targets.len());
    let mut custom_order_urls = Vec::with_capacity(targets.len());
    let mut store_urls = Vec::with_capacity(targets.len());
    let mut last_seen_at = Vec::with_capacity(targets.len());
    let mut created_at = Vec::with_capacity(targets.len());
    let mut updated_at = Vec::with_capacity(targets.len());

    for t in targets {
        ids.push(t.id);
        group_ids.push(t.group_id);
        vendor_slugs.push(t.vendor_slug.as_str());
        external_gids.push(t.external_gid.as_str());
        external_pids.push(t.external_pid.as_str());
        names.push(t.name.as_str());
        specs_json.push(
            serde_json::to_string(&t.specs)
                .map_err(|e| CoreError::Internal(format!("specs serialize failed: {e}")))?,
        );
        enabled.push(t.enabled);
        region_codes.push(t.region_code.as_str());
        china_optimized.push(t.china_optimized);
        let rt_strings: Vec<&str> = t.route_types.iter().map(|r| r.as_str()).collect();
        route_types_json.push(
            serde_json::to_string(&rt_strings)
                .map_err(|e| CoreError::Internal(format!("route_types serialize failed: {e}")))?,
        );
        custom_tags_json.push(
            serde_json::to_string(&t.custom_tags)
                .map_err(|e| CoreError::Internal(format!("custom_tags serialize failed: {e}")))?,
        );
        stock_statuses.push(t.stock_status.as_str());
        last_stock_changed_at.push(t.last_stock_changed_at);
        restock_alert_enabled.push(t.restock_alert_enabled);
        restock_cooldown_secs.push(t.restock_cooldown_secs.max(0));
        last_restock_alert_at.push(t.last_restock_alert_at);
        last_fault_alert_at.push(t.last_fault_alert_at);
        consecutive_failures.push(t.consecutive_failures.max(0));
        price_amount_cents.push(t.price_amount_cents);
        price_currency.push(t.price_currency.as_str());
        billing_cycle.push(t.billing_cycle.as_str());
        price_display.push(t.price_display.as_str());
        previous_price_amount_cents.push(t.previous_price_amount_cents);
        lowest_price_amount_cents.push(t.lowest_price_amount_cents);
        highest_price_amount_cents.push(t.highest_price_amount_cents);
        price_alert_enabled.push(t.price_alert_enabled);
        target_price_cents.push(t.target_price_cents);
        price_cooldown_secs.push(t.price_cooldown_secs.max(0));
        last_price_alert_at.push(t.last_price_alert_at);
        order_urls.push(t.order_url.as_str());
        custom_order_urls.push(t.custom_order_url.as_deref());
        store_urls.push(t.store_url.as_str());
        last_seen_at.push(t.last_seen_at);
        created_at.push(t.created_at);
        updated_at.push(t.updated_at);
    }

    sqlx::query(
        r#"
        INSERT INTO monitor_targets (
            id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
            region_code, china_optimized, route_types, custom_tags,
            stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
            last_restock_alert_at, last_fault_alert_at, consecutive_failures,
            price_amount_cents, price_currency, billing_cycle, price_display,
            previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
            price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
            order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
        )
        SELECT
            u.id, u.group_id, u.vendor_slug, u.external_gid, u.external_pid, u.name,
            u.specs_json::jsonb, u.enabled,
            u.region_code, u.china_optimized,
            ARRAY(SELECT jsonb_array_elements_text(u.route_types_json::jsonb)),
            ARRAY(SELECT jsonb_array_elements_text(u.custom_tags_json::jsonb)),
            u.stock_status, u.last_stock_changed_at, u.restock_alert_enabled, u.restock_cooldown_secs,
            u.last_restock_alert_at, u.last_fault_alert_at, u.consecutive_failures,
            u.price_amount_cents, u.price_currency, u.billing_cycle, u.price_display,
            u.previous_price_amount_cents, u.lowest_price_amount_cents, u.highest_price_amount_cents,
            u.price_alert_enabled, u.target_price_cents, u.price_cooldown_secs, u.last_price_alert_at,
            u.order_url, u.custom_order_url, u.store_url, u.last_seen_at, u.created_at, u.updated_at
        FROM UNNEST(
            $1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::bool[],
            $9::text[], $10::bool[], $11::text[], $12::text[],
            $13::text[], $14::timestamptz[], $15::bool[], $16::int4[],
            $17::timestamptz[], $18::timestamptz[], $19::int4[],
            $20::int8[], $21::text[], $22::text[], $23::text[],
            $24::int8[], $25::int8[], $26::int8[],
            $27::bool[], $28::int8[], $29::int4[], $30::timestamptz[],
            $31::text[], $32::text[], $33::text[], $34::timestamptz[], $35::timestamptz[], $36::timestamptz[]
        ) AS u(
            id, group_id, vendor_slug, external_gid, external_pid, name, specs_json, enabled,
            region_code, china_optimized, route_types_json, custom_tags_json,
            stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
            last_restock_alert_at, last_fault_alert_at, consecutive_failures,
            price_amount_cents, price_currency, billing_cycle, price_display,
            previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
            price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
            order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
        )
        ON CONFLICT (vendor_slug, external_pid) DO UPDATE SET
            group_id = EXCLUDED.group_id,
            external_gid = EXCLUDED.external_gid,
            name = EXCLUDED.name,
            specs = EXCLUDED.specs,
            stock_status = EXCLUDED.stock_status,
            last_stock_changed_at = EXCLUDED.last_stock_changed_at,
            last_restock_alert_at = EXCLUDED.last_restock_alert_at,
            last_fault_alert_at = EXCLUDED.last_fault_alert_at,
            consecutive_failures = EXCLUDED.consecutive_failures,
            price_amount_cents = EXCLUDED.price_amount_cents,
            price_currency = EXCLUDED.price_currency,
            billing_cycle = EXCLUDED.billing_cycle,
            price_display = EXCLUDED.price_display,
            previous_price_amount_cents = EXCLUDED.previous_price_amount_cents,
            lowest_price_amount_cents = EXCLUDED.lowest_price_amount_cents,
            highest_price_amount_cents = EXCLUDED.highest_price_amount_cents,
            last_price_alert_at = EXCLUDED.last_price_alert_at,
            order_url = EXCLUDED.order_url,
            store_url = EXCLUDED.store_url,
            last_seen_at = EXCLUDED.last_seen_at,
            updated_at = EXCLUDED.updated_at
        "#,
    )
    .bind(&ids)
    .bind(&group_ids)
    .bind(&vendor_slugs)
    .bind(&external_gids)
    .bind(&external_pids)
    .bind(&names)
    .bind(&specs_json)
    .bind(&enabled)
    .bind(&region_codes)
    .bind(&china_optimized)
    .bind(&route_types_json)
    .bind(&custom_tags_json)
    .bind(&stock_statuses)
    .bind(&last_stock_changed_at)
    .bind(&restock_alert_enabled)
    .bind(&restock_cooldown_secs)
    .bind(&last_restock_alert_at)
    .bind(&last_fault_alert_at)
    .bind(&consecutive_failures)
    .bind(&price_amount_cents)
    .bind(&price_currency)
    .bind(&billing_cycle)
    .bind(&price_display)
    .bind(&previous_price_amount_cents)
    .bind(&lowest_price_amount_cents)
    .bind(&highest_price_amount_cents)
    .bind(&price_alert_enabled)
    .bind(&target_price_cents)
    .bind(&price_cooldown_secs)
    .bind(&last_price_alert_at)
    .bind(&order_urls)
    .bind(&custom_order_urls)
    .bind(&store_urls)
    .bind(&last_seen_at)
    .bind(&created_at)
    .bind(&updated_at)
    .execute(&mut **tx)
    .await
    .map_err(map_pg_err)?;

    Ok(())
}

async fn flush_stock_events_tx(
    tx: &mut Transaction<'_, Postgres>,
    events: &[NewStockEvent],
) -> Result<(), CoreError> {
    let mut target_ids = Vec::with_capacity(events.len());
    let mut from_statuses = Vec::with_capacity(events.len());
    let mut to_statuses = Vec::with_capacity(events.len());
    let mut reasons = Vec::with_capacity(events.len());
    let mut recorded_at = Vec::with_capacity(events.len());

    for ev in events {
        target_ids.push(ev.target_id);
        from_statuses.push(ev.from_status.as_str());
        to_statuses.push(ev.to_status.as_str());
        reasons.push(ev.reason.as_deref());
        recorded_at.push(ev.recorded_at);
    }

    sqlx::query(
        r#"
        INSERT INTO stock_events (target_id, from_status, to_status, reason, recorded_at)
        SELECT u.target_id, u.from_status, u.to_status, u.reason, u.recorded_at
        FROM UNNEST($1::uuid[], $2::text[], $3::text[], $4::text[], $5::timestamptz[])
            AS u(target_id, from_status, to_status, reason, recorded_at)
        "#,
    )
    .bind(&target_ids)
    .bind(&from_statuses)
    .bind(&to_statuses)
    .bind(&reasons)
    .bind(&recorded_at)
    .execute(&mut **tx)
    .await
    .map_err(map_pg_err)?;

    Ok(())
}

async fn flush_price_history_tx(
    tx: &mut Transaction<'_, Postgres>,
    entries: &[NewPriceHistoryEntry],
) -> Result<(), CoreError> {
    let mut target_ids = Vec::with_capacity(entries.len());
    let mut price_amount_cents = Vec::with_capacity(entries.len());
    let mut price_currency = Vec::with_capacity(entries.len());
    let mut billing_cycle = Vec::with_capacity(entries.len());
    let mut price_display = Vec::with_capacity(entries.len());
    let mut recorded_at = Vec::with_capacity(entries.len());

    for entry in entries {
        target_ids.push(entry.target_id);
        price_amount_cents.push(entry.price_amount_cents);
        price_currency.push(entry.price_currency.as_str());
        billing_cycle.push(entry.billing_cycle.as_str());
        price_display.push(entry.price_display.as_str());
        recorded_at.push(entry.recorded_at);
    }

    sqlx::query(
        r#"
        INSERT INTO price_history (
            target_id, price_amount_cents, price_currency, billing_cycle, price_display, recorded_at
        )
        SELECT
            u.target_id, u.price_amount_cents, u.price_currency, u.billing_cycle, u.price_display, u.recorded_at
        FROM UNNEST(
            $1::uuid[], $2::int8[], $3::text[], $4::text[], $5::text[], $6::timestamptz[]
        ) AS u(
            target_id, price_amount_cents, price_currency, billing_cycle, price_display, recorded_at
        )
        "#,
    )
    .bind(&target_ids)
    .bind(&price_amount_cents)
    .bind(&price_currency)
    .bind(&billing_cycle)
    .bind(&price_display)
    .bind(&recorded_at)
    .execute(&mut **tx)
    .await
    .map_err(map_pg_err)?;

    Ok(())
}

async fn flush_audit_logs_tx(
    tx: &mut Transaction<'_, Postgres>,
    logs: &[NewAuditLogEntry],
) -> Result<(), CoreError> {
    let mut ids = Vec::with_capacity(logs.len());
    let mut event_types = Vec::with_capacity(logs.len());
    let mut channel_types = Vec::with_capacity(logs.len());
    let mut vendor_slugs = Vec::with_capacity(logs.len());
    let mut group_ids = Vec::with_capacity(logs.len());
    let mut target_ids = Vec::with_capacity(logs.len());
    let mut actor_subs = Vec::with_capacity(logs.len());
    let mut recipient_summaries = Vec::with_capacity(logs.len());
    let mut statuses = Vec::with_capacity(logs.len());
    let mut messages = Vec::with_capacity(logs.len());
    let mut metadata_json = Vec::with_capacity(logs.len());

    for log in logs {
        ids.push(Uuid::new_v4());
        event_types.push(log.event_type.as_str());
        channel_types.push(log.channel_type.map(|c| c.as_str()));
        vendor_slugs.push(log.vendor_slug.as_deref());
        group_ids.push(log.group_id);
        target_ids.push(log.target_id);
        actor_subs.push(log.actor_sub.as_deref());
        recipient_summaries.push(log.recipient_summary.as_deref());
        statuses.push(log.status.as_str());
        messages.push(log.message.as_deref());
        metadata_json.push(
            serde_json::to_string(&log.metadata)
                .map_err(|e| CoreError::Internal(format!("metadata serialize failed: {e}")))?,
        );
    }

    sqlx::query(
        r#"
        INSERT INTO audit_logs (
            id, event_type, channel_type, vendor_slug, group_id, target_id,
            actor_sub, recipient_summary, status, message, metadata
        )
        SELECT
            u.id, u.event_type, u.channel_type, u.vendor_slug, u.group_id, u.target_id,
            u.actor_sub, u.recipient_summary, u.status, u.message, u.metadata_json::jsonb
        FROM UNNEST(
            $1::uuid[], $2::text[], $3::text[], $4::text[], $5::uuid[], $6::uuid[],
            $7::text[], $8::text[], $9::text[], $10::text[], $11::text[]
        ) AS u(
            id, event_type, channel_type, vendor_slug, group_id, target_id,
            actor_sub, recipient_summary, status, message, metadata_json
        )
        "#,
    )
    .bind(&ids)
    .bind(&event_types)
    .bind(&channel_types)
    .bind(&vendor_slugs)
    .bind(&group_ids)
    .bind(&target_ids)
    .bind(&actor_subs)
    .bind(&recipient_summaries)
    .bind(&statuses)
    .bind(&messages)
    .bind(&metadata_json)
    .execute(&mut **tx)
    .await
    .map_err(map_pg_err)?;

    Ok(())
}

#[async_trait]
impl GroupRepository for PgRepositoryStore {
    async fn list_groups(&self, vendor_slug: Option<&str>) -> Result<Vec<MonitorGroup>, CoreError> {
        let rows = match vendor_slug.map(str::trim).filter(|s| !s.is_empty()) {
            Some(slug) => sqlx::query(
                r#"
                    SELECT id, vendor_slug, external_gid, name, icon_url, region_code,
                           china_optimized, route_types, enabled, poll_interval_secs,
                           last_hash, last_probed_at, last_checkpoint_at,
                           consecutive_failures, last_error, created_at, updated_at
                    FROM monitor_groups
                    WHERE vendor_slug = $1
                    ORDER BY created_at ASC, name ASC
                    "#,
            )
            .bind(slug)
            .fetch_all(&self.pool)
            .await
            .map_err(map_pg_err)?,
            None => sqlx::query(
                r#"
                    SELECT id, vendor_slug, external_gid, name, icon_url, region_code,
                           china_optimized, route_types, enabled, poll_interval_secs,
                           last_hash, last_probed_at, last_checkpoint_at,
                           consecutive_failures, last_error, created_at, updated_at
                    FROM monitor_groups
                    ORDER BY created_at ASC, name ASC
                    "#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(map_pg_err)?,
        };
        rows.iter().map(parse_group_row).collect()
    }

    async fn get_group_by_id(&self, id: Uuid) -> Result<Option<MonitorGroup>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, vendor_slug, external_gid, name, icon_url, region_code,
                   china_optimized, route_types, enabled, poll_interval_secs,
                   last_hash, last_probed_at, last_checkpoint_at,
                   consecutive_failures, last_error, created_at, updated_at
            FROM monitor_groups
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_group_row).transpose()
    }

    async fn get_group_by_vendor_gid(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<MonitorGroup>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, vendor_slug, external_gid, name, icon_url, region_code,
                   china_optimized, route_types, enabled, poll_interval_secs,
                   last_hash, last_probed_at, last_checkpoint_at,
                   consecutive_failures, last_error, created_at, updated_at
            FROM monitor_groups
            WHERE vendor_slug = $1 AND external_gid = $2
            "#,
        )
        .bind(vendor_slug)
        .bind(external_gid)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_group_row).transpose()
    }

    async fn upsert_group(&self, cmd: UpsertGroupCmd) -> Result<MonitorGroup, CoreError> {
        if cmd.poll_interval_secs <= 0 {
            return Err(CoreError::InvalidInput(
                "pollIntervalSecs must be positive".to_owned(),
            ));
        }
        let route_types: Vec<String> = cmd
            .route_types
            .iter()
            .map(|r| r.as_str().to_owned())
            .collect();

        let row = sqlx::query(
            r#"
            INSERT INTO monitor_groups (
                id, vendor_slug, external_gid, name, icon_url, region_code,
                china_optimized, route_types, poll_interval_secs
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            ON CONFLICT (vendor_slug, external_gid) DO UPDATE SET
                name = EXCLUDED.name,
                icon_url = COALESCE(EXCLUDED.icon_url, monitor_groups.icon_url),
                updated_at = NOW()
            RETURNING id, vendor_slug, external_gid, name, icon_url, region_code,
                      china_optimized, route_types, enabled, poll_interval_secs,
                      last_hash, last_probed_at, last_checkpoint_at,
                      consecutive_failures, last_error, created_at, updated_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(&cmd.vendor_slug)
        .bind(&cmd.external_gid)
        .bind(&cmd.name)
        .bind(&cmd.icon_url)
        .bind(&cmd.region_code)
        .bind(cmd.china_optimized)
        .bind(&route_types)
        .bind(cmd.poll_interval_secs)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_group_row(&row)
    }

    async fn update_group_probe_state(
        &self,
        group_id: Uuid,
        last_hash: Option<&str>,
        last_probed_at: DateTime<Utc>,
        consecutive_failures: i32,
        last_error: Option<&str>,
    ) -> Result<(), CoreError> {
        let res = sqlx::query(
            r#"
            UPDATE monitor_groups
            SET last_hash = $2,
                last_probed_at = $3,
                consecutive_failures = $4,
                last_error = $5,
                updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(group_id)
        .bind(last_hash)
        .bind(last_probed_at)
        .bind(consecutive_failures.max(0))
        .bind(last_error)
        .execute(&self.pool)
        .await
        .map_err(map_pg_err)?;

        if res.rows_affected() == 0 {
            return Err(CoreError::NotFound(format!(
                "monitor group {group_id} not found"
            )));
        }
        Ok(())
    }

    async fn batch_checkpoint_heartbeats(
        &self,
        updates: &[GroupHeartbeatUpdate],
    ) -> Result<u64, CoreError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let ids: Vec<Uuid> = updates.iter().map(|u| u.group_id).collect();
        let probed: Vec<DateTime<Utc>> = updates.iter().map(|u| u.last_probed_at).collect();
        let checkpointed: Vec<DateTime<Utc>> =
            updates.iter().map(|u| u.last_checkpoint_at).collect();

        let res = sqlx::query(
            r#"
            UPDATE monitor_groups AS mg
            SET last_probed_at = u.last_probed_at,
                last_checkpoint_at = u.last_checkpoint_at,
                updated_at = NOW()
            FROM UNNEST($1::uuid[], $2::timestamptz[], $3::timestamptz[])
                AS u(id, last_probed_at, last_checkpoint_at)
            WHERE mg.id = u.id
            "#,
        )
        .bind(&ids)
        .bind(&probed)
        .bind(&checkpointed)
        .execute(&self.pool)
        .await
        .map_err(map_pg_err)?;

        Ok(res.rows_affected())
    }
}

#[async_trait]
impl TargetRepository for PgRepositoryStore {
    async fn list_targets(
        &self,
        filter: &TargetFilterQuery,
    ) -> Result<Vec<MonitorTarget>, CoreError> {
        let mut qb = QueryBuilder::<Postgres>::new(
            r#"
            SELECT id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
                   region_code, china_optimized, route_types, custom_tags,
                   stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
                   last_restock_alert_at, last_fault_alert_at, consecutive_failures,
                   price_amount_cents, price_currency, billing_cycle, price_display,
                   previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
                   price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
                   order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
            FROM monitor_targets
            WHERE 1=1
            "#,
        );

        if let Some(slug) = filter
            .vendor_slug
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qb.push(" AND vendor_slug = ");
            qb.push_bind(slug);
        }
        if let Some(group_id) = filter.group_id {
            qb.push(" AND group_id = ");
            qb.push_bind(group_id);
        }
        if let Some(region) = filter
            .region_code
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qb.push(" AND LOWER(region_code) = LOWER(");
            qb.push_bind(region);
            qb.push(")");
        }
        if let Some(route_type) = filter.route_type {
            qb.push(" AND ");
            qb.push_bind(route_type.as_str());
            qb.push(" = ANY(route_types)");
        }
        if let Some(china_optimized) = filter.china_optimized {
            qb.push(" AND china_optimized = ");
            qb.push_bind(china_optimized);
        }
        if let Some(stock_status) = filter.stock_status {
            qb.push(" AND stock_status = ");
            qb.push_bind(stock_status.as_str());
        }
        if let Some(tag) = filter
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            qb.push(" AND ");
            qb.push_bind(tag);
            qb.push(" = ANY(custom_tags)");
        }
        if let Some(q) = filter.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let pattern = format!("%{q}%");
            qb.push(" AND (name ILIKE ");
            qb.push_bind(pattern.clone());
            qb.push(" OR external_pid ILIKE ");
            qb.push_bind(pattern.clone());
            qb.push(" OR vendor_slug ILIKE ");
            qb.push_bind(pattern.clone());
            qb.push(" OR region_code ILIKE ");
            qb.push_bind(pattern.clone());
            qb.push(" OR specs::text ILIKE ");
            qb.push_bind(pattern);
            qb.push(")");
        }

        qb.push(" ORDER BY created_at ASC, name ASC");
        let rows = qb.build().fetch_all(&self.pool).await.map_err(map_pg_err)?;
        rows.iter().map(parse_target_row).collect()
    }

    async fn list_targets_in_group(&self, group_id: Uuid) -> Result<Vec<MonitorTarget>, CoreError> {
        let rows = sqlx::query(
            r#"
            SELECT id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
                   region_code, china_optimized, route_types, custom_tags,
                   stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
                   last_restock_alert_at, last_fault_alert_at, consecutive_failures,
                   price_amount_cents, price_currency, billing_cycle, price_display,
                   previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
                   price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
                   order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
            FROM monitor_targets
            WHERE group_id = $1
            ORDER BY created_at ASC, name ASC
            "#,
        )
        .bind(group_id)
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;
        rows.iter().map(parse_target_row).collect()
    }

    async fn get_target_by_id(&self, id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
                   region_code, china_optimized, route_types, custom_tags,
                   stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
                   last_restock_alert_at, last_fault_alert_at, consecutive_failures,
                   price_amount_cents, price_currency, billing_cycle, price_display,
                   previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
                   price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
                   order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
            FROM monitor_targets
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_target_row).transpose()
    }

    async fn upsert_target(&self, cmd: UpsertTargetCmd) -> Result<MonitorTarget, CoreError> {
        let order_url = validate_http_url(&cmd.order_url)?;
        let store_url = validate_http_url(&cmd.store_url)?;
        let route_types: Vec<String> = cmd
            .route_types
            .iter()
            .map(|r| r.as_str().to_owned())
            .collect();

        let row = sqlx::query(
            r#"
            INSERT INTO monitor_targets (
                id, group_id, vendor_slug, external_gid, external_pid, name, specs,
                region_code, china_optimized, route_types, restock_cooldown_secs,
                price_cooldown_secs, order_url, store_url
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)
            ON CONFLICT (vendor_slug, external_pid) DO UPDATE SET
                group_id = EXCLUDED.group_id,
                external_gid = EXCLUDED.external_gid,
                name = EXCLUDED.name,
                specs = EXCLUDED.specs,
                order_url = EXCLUDED.order_url,
                store_url = EXCLUDED.store_url,
                updated_at = NOW()
            RETURNING id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
                      region_code, china_optimized, route_types, custom_tags,
                      stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
                      last_restock_alert_at, last_fault_alert_at, consecutive_failures,
                      price_amount_cents, price_currency, billing_cycle, price_display,
                      previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
                      price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
                      order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(cmd.group_id)
        .bind(&cmd.vendor_slug)
        .bind(&cmd.external_gid)
        .bind(&cmd.external_pid)
        .bind(&cmd.name)
        .bind(Json(&cmd.specs))
        .bind(&cmd.region_code)
        .bind(cmd.china_optimized)
        .bind(&route_types)
        .bind(
            cmd.restock_cooldown_secs
                .unwrap_or(DEFAULT_RESTOCK_COOLDOWN_SECS)
                .max(0),
        )
        .bind(
            cmd.price_cooldown_secs
                .unwrap_or(DEFAULT_PRICE_COOLDOWN_SECS)
                .max(0),
        )
        .bind(&order_url)
        .bind(&store_url)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_target_row(&row)
    }

    async fn save_target_state(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        let res = sqlx::query(
            r#"
            UPDATE monitor_targets
            SET name = $2,
                specs = $3,
                stock_status = $4,
                last_stock_changed_at = $5,
                last_restock_alert_at = $6,
                last_fault_alert_at = $7,
                consecutive_failures = $8,
                price_amount_cents = $9,
                price_currency = $10,
                billing_cycle = $11,
                price_display = $12,
                previous_price_amount_cents = $13,
                lowest_price_amount_cents = $14,
                highest_price_amount_cents = $15,
                last_price_alert_at = $16,
                order_url = $17,
                store_url = $18,
                last_seen_at = $19,
                updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(target.id)
        .bind(&target.name)
        .bind(Json(&target.specs))
        .bind(target.stock_status.as_str())
        .bind(target.last_stock_changed_at)
        .bind(target.last_restock_alert_at)
        .bind(target.last_fault_alert_at)
        .bind(target.consecutive_failures.max(0))
        .bind(target.price_amount_cents)
        .bind(&target.price_currency)
        .bind(&target.billing_cycle)
        .bind(&target.price_display)
        .bind(target.previous_price_amount_cents)
        .bind(target.lowest_price_amount_cents)
        .bind(target.highest_price_amount_cents)
        .bind(target.last_price_alert_at)
        .bind(&target.order_url)
        .bind(&target.store_url)
        .bind(target.last_seen_at)
        .execute(&self.pool)
        .await
        .map_err(map_pg_err)?;

        if res.rows_affected() == 0 {
            return Err(CoreError::NotFound(format!(
                "monitor target {} not found",
                target.id
            )));
        }
        Ok(())
    }

    async fn update_target_user_fields(
        &self,
        id: Uuid,
        cmd: UpdateTargetCmd,
    ) -> Result<MonitorTarget, CoreError> {
        let normalized = validate_update_target_cmd(&cmd)?;
        let route_types_opt: Option<Vec<String>> = normalized
            .route_types
            .map(|rts| rts.into_iter().map(|r| r.as_str().to_owned()).collect());
        let (update_target_price, target_price_val) = match normalized.target_price_cents {
            Some(v) => (true, v),
            None => (false, None),
        };
        let (update_custom_order_url, custom_order_url_val) = match normalized.custom_order_url {
            Some(v) => (true, v),
            None => (false, None),
        };

        let row = sqlx::query(
            r#"
            UPDATE monitor_targets
            SET region_code = COALESCE($2, region_code),
                china_optimized = COALESCE($3, china_optimized),
                route_types = COALESCE($4, route_types),
                custom_tags = COALESCE($5, custom_tags),
                price_alert_enabled = COALESCE($6, price_alert_enabled),
                target_price_cents = CASE WHEN $7 THEN $8 ELSE target_price_cents END,
                custom_order_url = CASE WHEN $9 THEN $10 ELSE custom_order_url END,
                enabled = COALESCE($11, enabled),
                restock_cooldown_secs = COALESCE($12, restock_cooldown_secs),
                price_cooldown_secs = COALESCE($13, price_cooldown_secs),
                store_url = COALESCE($14, store_url),
                restock_alert_enabled = COALESCE($15, restock_alert_enabled),
                updated_at = NOW()
            WHERE id = $1
            RETURNING id, group_id, vendor_slug, external_gid, external_pid, name, specs, enabled,
                      region_code, china_optimized, route_types, custom_tags,
                      stock_status, last_stock_changed_at, restock_alert_enabled, restock_cooldown_secs,
                      last_restock_alert_at, last_fault_alert_at, consecutive_failures,
                      price_amount_cents, price_currency, billing_cycle, price_display,
                      previous_price_amount_cents, lowest_price_amount_cents, highest_price_amount_cents,
                      price_alert_enabled, target_price_cents, price_cooldown_secs, last_price_alert_at,
                      order_url, custom_order_url, store_url, last_seen_at, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(normalized.region_code)
        .bind(normalized.china_optimized)
        .bind(route_types_opt)
        .bind(normalized.custom_tags)
        .bind(normalized.price_alert_enabled)
        .bind(update_target_price)
        .bind(target_price_val)
        .bind(update_custom_order_url)
        .bind(custom_order_url_val)
        .bind(normalized.enabled)
        .bind(normalized.restock_cooldown_secs)
        .bind(normalized.price_cooldown_secs)
        .bind(normalized.store_url)
        .bind(normalized.restock_alert_enabled)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?
        .ok_or_else(|| CoreError::NotFound(format!("monitor target {id} not found")))?;

        parse_target_row(&row)
    }
}

#[async_trait]
impl PriceHistoryRepository for PgRepositoryStore {
    async fn append_price_history(
        &self,
        entry: NewPriceHistoryEntry,
    ) -> Result<PriceHistoryEntry, CoreError> {
        if entry.price_amount_cents < 0 {
            return Err(CoreError::InvalidInput(
                "priceAmountCents must be non-negative".to_owned(),
            ));
        }
        let row = sqlx::query(
            r#"
            INSERT INTO price_history (
                target_id, price_amount_cents, price_currency, billing_cycle, price_display, recorded_at
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, target_id, price_amount_cents, price_currency, billing_cycle, price_display, recorded_at
            "#,
        )
        .bind(entry.target_id)
        .bind(entry.price_amount_cents)
        .bind(&entry.price_currency)
        .bind(&entry.billing_cycle)
        .bind(&entry.price_display)
        .bind(entry.recorded_at)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_price_history_row(&row)
    }

    async fn list_price_history(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<PriceHistoryEntry>, CoreError> {
        let limit_i64 = i64::try_from(limit.clamp(1, 1000)).unwrap_or(200);
        let rows = sqlx::query(
            r#"
            SELECT id, target_id, price_amount_cents, price_currency, billing_cycle, price_display, recorded_at
            FROM price_history
            WHERE target_id = $1
            ORDER BY recorded_at DESC, id DESC
            LIMIT $2
            "#,
        )
        .bind(target_id)
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;
        rows.iter().map(parse_price_history_row).collect()
    }
}

#[async_trait]
impl StockEventRepository for PgRepositoryStore {
    async fn append_stock_event(&self, event: NewStockEvent) -> Result<StockEvent, CoreError> {
        let row = sqlx::query(
            r#"
            INSERT INTO stock_events (target_id, from_status, to_status, reason, recorded_at)
            VALUES ($1, $2, $3, $4, $5)
            RETURNING id, target_id, from_status, to_status, reason, recorded_at
            "#,
        )
        .bind(event.target_id)
        .bind(event.from_status.as_str())
        .bind(event.to_status.as_str())
        .bind(&event.reason)
        .bind(event.recorded_at)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_stock_event_row(&row)
    }

    async fn list_stock_events(
        &self,
        target_id: Uuid,
        limit: usize,
    ) -> Result<Vec<StockEvent>, CoreError> {
        let limit_i64 = i64::try_from(limit.clamp(1, 1000)).unwrap_or(200);
        let rows = sqlx::query(
            r#"
            SELECT id, target_id, from_status, to_status, reason, recorded_at
            FROM stock_events
            WHERE target_id = $1
            ORDER BY recorded_at DESC, id DESC
            LIMIT $2
            "#,
        )
        .bind(target_id)
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;
        rows.iter().map(parse_stock_event_row).collect()
    }
}

#[async_trait]
impl PromoRepository for PgRepositoryStore {
    async fn list_promos(&self) -> Result<Vec<PromoCode>, CoreError> {
        let rows = sqlx::query(
            r#"
            SELECT id, scope_type, vendor_slug, group_id, target_id, code,
                   discount_label, discount_type, discount_value,
                   notes, expires_at, enabled, created_at, updated_at
            FROM promo_codes
            ORDER BY created_at DESC
            "#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;
        rows.iter().map(parse_promo_row).collect()
    }

    async fn list_active_promos_for_target(
        &self,
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<AggregatedPromo>, CoreError> {
        let rows = sqlx::query(
            r#"
            SELECT id, scope_type, vendor_slug, group_id, target_id, code,
                   discount_label, discount_type, discount_value,
                   notes, expires_at, enabled, created_at, updated_at
            FROM promo_codes
            WHERE enabled = TRUE
              AND (expires_at IS NULL OR expires_at > $4)
              AND (
                  (scope_type = 'target' AND target_id = $3)
                  OR (scope_type = 'group' AND group_id = $2 AND target_id IS NULL)
                  OR (scope_type = 'vendor' AND vendor_slug = $1 AND group_id IS NULL AND target_id IS NULL)
              )
            ORDER BY
                CASE scope_type
                    WHEN 'target' THEN 0
                    WHEN 'group' THEN 1
                    ELSE 2
                END ASC,
                created_at DESC
            "#,
        )
        .bind(vendor_slug)
        .bind(group_id)
        .bind(target_id)
        .bind(now)
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;

        let promos: Vec<PromoCode> = rows
            .iter()
            .map(parse_promo_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(promos.iter().map(AggregatedPromo::from).collect())
    }

    async fn create_promo(&self, cmd: CreatePromoCmd) -> Result<PromoCode, CoreError> {
        let normalized = validate_create_promo_cmd(&cmd)?;
        let row = sqlx::query(
            r#"
            INSERT INTO promo_codes (
                id, scope_type, vendor_slug, group_id, target_id,
                code, discount_label, discount_type, discount_value,
                notes, expires_at, enabled
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
            RETURNING id, scope_type, vendor_slug, group_id, target_id, code,
                      discount_label, discount_type, discount_value,
                      notes, expires_at, enabled, created_at, updated_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(normalized.scope_type.as_str())
        .bind(&normalized.vendor_slug)
        .bind(normalized.group_id)
        .bind(normalized.target_id)
        .bind(&normalized.code)
        .bind(&normalized.discount_label)
        .bind(normalized.discount_type.map(|dt| dt.as_str().to_owned()))
        .bind(normalized.discount_value)
        .bind(&normalized.notes)
        .bind(normalized.expires_at)
        .bind(normalized.enabled)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_promo_row(&row)
    }

    async fn update_promo(&self, id: Uuid, cmd: UpdatePromoCmd) -> Result<PromoCode, CoreError> {
        let normalized = validate_update_promo_cmd(&cmd)?;
        let (update_dt, dt_val) = match normalized.discount_type {
            Some(v) => (true, v.map(|dt| dt.as_str().to_owned())),
            None => (false, None),
        };
        let (update_dv, dv_val) = match normalized.discount_value {
            Some(v) => (true, v),
            None => (false, None),
        };
        let (update_notes, notes_val) = match normalized.notes {
            Some(v) => (true, v),
            None => (false, None),
        };
        let (update_expires, expires_val) = match normalized.expires_at {
            Some(v) => (true, v),
            None => (false, None),
        };

        let row = sqlx::query(
            r#"
            UPDATE promo_codes
            SET code = COALESCE($2, code),
                discount_label = COALESCE($3, discount_label),
                notes = CASE WHEN $4 THEN $5 ELSE notes END,
                expires_at = CASE WHEN $6 THEN $7 ELSE expires_at END,
                enabled = COALESCE($8, enabled),
                discount_type = CASE WHEN $9 THEN $10 ELSE discount_type END,
                discount_value = CASE WHEN $11 THEN $12 ELSE discount_value END,
                updated_at = NOW()
            WHERE id = $1
            RETURNING id, scope_type, vendor_slug, group_id, target_id, code,
                      discount_label, discount_type, discount_value,
                      notes, expires_at, enabled, created_at, updated_at
            "#,
        )
        .bind(id)
        .bind(normalized.code)
        .bind(normalized.discount_label)
        .bind(update_notes)
        .bind(notes_val)
        .bind(update_expires)
        .bind(expires_val)
        .bind(normalized.enabled)
        .bind(update_dt)
        .bind(dt_val)
        .bind(update_dv)
        .bind(dv_val)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?
        .ok_or_else(|| CoreError::NotFound(format!("promo code {id} not found")))?;

        parse_promo_row(&row)
    }

    async fn delete_promo(&self, id: Uuid) -> Result<(), CoreError> {
        let res = sqlx::query("DELETE FROM promo_codes WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(map_pg_err)?;
        if res.rows_affected() == 0 {
            return Err(CoreError::NotFound(format!("promo code {id} not found")));
        }
        Ok(())
    }
}

#[async_trait]
impl SettingsRepository for PgRepositoryStore {
    async fn get_notification_setting(
        &self,
        channel_type: NotificationChannelType,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, channel_type, enabled, config_encrypted, config_hint, updated_by, updated_at
            FROM notification_settings
            WHERE channel_type = $1
            "#,
        )
        .bind(channel_type.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_notification_setting_row).transpose()
    }

    async fn upsert_notification_setting(
        &self,
        channel_type: NotificationChannelType,
        enabled: bool,
        config_encrypted: &str,
        config_hint: &str,
        updated_by: Option<Uuid>,
    ) -> Result<NotificationSettingsRecord, CoreError> {
        let row = sqlx::query(
            r#"
            INSERT INTO notification_settings (
                id, channel_type, enabled, config_encrypted, config_hint, updated_by
            )
            VALUES ($1, $2, $3, $4, $5, $6)
            ON CONFLICT (channel_type) DO UPDATE SET
                enabled = EXCLUDED.enabled,
                config_encrypted = EXCLUDED.config_encrypted,
                config_hint = EXCLUDED.config_hint,
                updated_by = EXCLUDED.updated_by,
                updated_at = NOW()
            RETURNING id, channel_type, enabled, config_encrypted, config_hint, updated_by, updated_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(channel_type.as_str())
        .bind(enabled)
        .bind(config_encrypted)
        .bind(config_hint)
        .bind(updated_by)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_notification_setting_row(&row)
    }
}

#[async_trait]
impl AuditLogRepository for PgRepositoryStore {
    async fn append_audit_log(&self, entry: NewAuditLogEntry) -> Result<AuditLogEntry, CoreError> {
        let row = sqlx::query(
            r#"
            INSERT INTO audit_logs (
                id, event_type, channel_type, vendor_slug, group_id, target_id,
                actor_sub, recipient_summary, status, message, metadata
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            RETURNING id, event_type, channel_type, vendor_slug, group_id, target_id,
                      actor_sub, recipient_summary, status, message, metadata, created_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(&entry.event_type)
        .bind(entry.channel_type.map(|c| c.as_str().to_owned()))
        .bind(&entry.vendor_slug)
        .bind(entry.group_id)
        .bind(entry.target_id)
        .bind(&entry.actor_sub)
        .bind(&entry.recipient_summary)
        .bind(&entry.status)
        .bind(&entry.message)
        .bind(Json(&entry.metadata))
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_audit_log_row(&row)
    }

    async fn list_audit_logs(&self, limit: usize) -> Result<Vec<AuditLogEntry>, CoreError> {
        let limit_i64 = i64::try_from(limit.clamp(1, 1000)).unwrap_or(100);
        let rows = sqlx::query(
            r#"
            SELECT id, event_type, channel_type, vendor_slug, group_id, target_id,
                   actor_sub, recipient_summary, status, message, metadata, created_at
            FROM audit_logs
            ORDER BY created_at DESC
            LIMIT $1
            "#,
        )
        .bind(limit_i64)
        .fetch_all(&self.pool)
        .await
        .map_err(map_pg_err)?;
        rows.iter().map(parse_audit_log_row).collect()
    }
}

#[async_trait]
impl UserRepository for PgRepositoryStore {
    async fn upsert_user(&self, cmd: UpsertUserCmd) -> Result<UserRecord, CoreError> {
        let sub = cmd.oidc_sub.trim();
        if sub.is_empty() {
            return Err(CoreError::InvalidInput(
                "oidcSub cannot be empty".to_owned(),
            ));
        }
        let row = sqlx::query(
            r#"
            INSERT INTO users (id, oidc_sub, email, display_name, role, last_login_at)
            VALUES ($1, $2, $3, $4, $5, NOW())
            ON CONFLICT (oidc_sub) DO UPDATE SET
                email = EXCLUDED.email,
                display_name = EXCLUDED.display_name,
                role = EXCLUDED.role,
                last_login_at = NOW()
            RETURNING id, oidc_sub, email, display_name, role, created_at, last_login_at
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(sub)
        .bind(&cmd.email)
        .bind(&cmd.display_name)
        .bind(&cmd.role)
        .fetch_one(&self.pool)
        .await
        .map_err(map_pg_err)?;

        parse_user_row(&row)
    }

    async fn get_user_by_id(&self, id: Uuid) -> Result<Option<UserRecord>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, oidc_sub, email, display_name, role, created_at, last_login_at
            FROM users
            WHERE id = $1
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_user_row).transpose()
    }

    async fn get_user_by_sub(&self, oidc_sub: &str) -> Result<Option<UserRecord>, CoreError> {
        let row = sqlx::query(
            r#"
            SELECT id, oidc_sub, email, display_name, role, created_at, last_login_at
            FROM users
            WHERE oidc_sub = $1
            "#,
        )
        .bind(oidc_sub)
        .fetch_optional(&self.pool)
        .await
        .map_err(map_pg_err)?;
        row.as_ref().map(parse_user_row).transpose()
    }
}

fn map_pg_err(err: sqlx::Error) -> CoreError {
    match &err {
        sqlx::Error::RowNotFound => CoreError::NotFound("requested record not found".to_owned()),
        sqlx::Error::Database(db_err) => match db_err.code().as_deref() {
            Some("23505") => CoreError::Conflict("resource already exists".to_owned()),
            Some("23503") => CoreError::NotFound("referenced parent record not found".to_owned()),
            Some("23514") | Some("22P02") => {
                CoreError::InvalidInput("database constraint or format violation".to_owned())
            }
            _ => CoreError::Database(format!("database operation failed: {err}")),
        },
        _ => CoreError::Database(format!("database operation failed: {err}")),
    }
}

fn col_err(col: &'static str, err: sqlx::Error) -> CoreError {
    CoreError::Database(format!("failed to decode column `{col}`: {err}"))
}

fn parse_route_types_col(raw: Vec<String>) -> Result<Vec<RouteType>, CoreError> {
    raw.into_iter().map(|s| s.parse::<RouteType>()).collect()
}

fn parse_user_row(row: &PgRow) -> Result<UserRecord, CoreError> {
    Ok(UserRecord {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        oidc_sub: row
            .try_get("oidc_sub")
            .map_err(|e| col_err("oidc_sub", e))?,
        email: row.try_get("email").map_err(|e| col_err("email", e))?,
        display_name: row
            .try_get("display_name")
            .map_err(|e| col_err("display_name", e))?,
        role: row.try_get("role").map_err(|e| col_err("role", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| col_err("created_at", e))?,
        last_login_at: row
            .try_get("last_login_at")
            .map_err(|e| col_err("last_login_at", e))?,
    })
}

fn parse_group_row(row: &PgRow) -> Result<MonitorGroup, CoreError> {
    let route_raw: Vec<String> = row
        .try_get("route_types")
        .map_err(|e| col_err("route_types", e))?;
    Ok(MonitorGroup {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        vendor_slug: row
            .try_get("vendor_slug")
            .map_err(|e| col_err("vendor_slug", e))?,
        external_gid: row
            .try_get("external_gid")
            .map_err(|e| col_err("external_gid", e))?,
        name: row.try_get("name").map_err(|e| col_err("name", e))?,
        icon_url: row
            .try_get("icon_url")
            .map_err(|e| col_err("icon_url", e))?,
        region_code: row
            .try_get("region_code")
            .map_err(|e| col_err("region_code", e))?,
        china_optimized: row
            .try_get("china_optimized")
            .map_err(|e| col_err("china_optimized", e))?,
        route_types: parse_route_types_col(route_raw)?,
        enabled: row.try_get("enabled").map_err(|e| col_err("enabled", e))?,
        poll_interval_secs: row
            .try_get("poll_interval_secs")
            .map_err(|e| col_err("poll_interval_secs", e))?,
        last_hash: row
            .try_get("last_hash")
            .map_err(|e| col_err("last_hash", e))?,
        last_probed_at: row
            .try_get("last_probed_at")
            .map_err(|e| col_err("last_probed_at", e))?,
        last_checkpoint_at: row
            .try_get("last_checkpoint_at")
            .map_err(|e| col_err("last_checkpoint_at", e))?,
        consecutive_failures: row
            .try_get("consecutive_failures")
            .map_err(|e| col_err("consecutive_failures", e))?,
        last_error: row
            .try_get("last_error")
            .map_err(|e| col_err("last_error", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| col_err("created_at", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| col_err("updated_at", e))?,
    })
}

fn parse_target_row(row: &PgRow) -> Result<MonitorTarget, CoreError> {
    let Json(specs): Json<Vec<String>> = row.try_get("specs").map_err(|e| col_err("specs", e))?;
    let route_raw: Vec<String> = row
        .try_get("route_types")
        .map_err(|e| col_err("route_types", e))?;
    let stock_raw: String = row
        .try_get("stock_status")
        .map_err(|e| col_err("stock_status", e))?;

    Ok(MonitorTarget {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        group_id: row
            .try_get("group_id")
            .map_err(|e| col_err("group_id", e))?,
        vendor_slug: row
            .try_get("vendor_slug")
            .map_err(|e| col_err("vendor_slug", e))?,
        external_gid: row
            .try_get("external_gid")
            .map_err(|e| col_err("external_gid", e))?,
        external_pid: row
            .try_get("external_pid")
            .map_err(|e| col_err("external_pid", e))?,
        name: row.try_get("name").map_err(|e| col_err("name", e))?,
        specs,
        enabled: row.try_get("enabled").map_err(|e| col_err("enabled", e))?,
        region_code: row
            .try_get("region_code")
            .map_err(|e| col_err("region_code", e))?,
        china_optimized: row
            .try_get("china_optimized")
            .map_err(|e| col_err("china_optimized", e))?,
        route_types: parse_route_types_col(route_raw)?,
        custom_tags: row
            .try_get("custom_tags")
            .map_err(|e| col_err("custom_tags", e))?,
        stock_status: stock_raw.parse::<StockStatus>()?,
        last_stock_changed_at: row
            .try_get("last_stock_changed_at")
            .map_err(|e| col_err("last_stock_changed_at", e))?,
        restock_alert_enabled: row
            .try_get("restock_alert_enabled")
            .map_err(|e| col_err("restock_alert_enabled", e))?,
        restock_cooldown_secs: row
            .try_get("restock_cooldown_secs")
            .map_err(|e| col_err("restock_cooldown_secs", e))?,
        last_restock_alert_at: row
            .try_get("last_restock_alert_at")
            .map_err(|e| col_err("last_restock_alert_at", e))?,
        last_fault_alert_at: row
            .try_get("last_fault_alert_at")
            .map_err(|e| col_err("last_fault_alert_at", e))?,
        consecutive_failures: row
            .try_get("consecutive_failures")
            .map_err(|e| col_err("consecutive_failures", e))?,
        price_amount_cents: row
            .try_get("price_amount_cents")
            .map_err(|e| col_err("price_amount_cents", e))?,
        price_currency: row
            .try_get("price_currency")
            .map_err(|e| col_err("price_currency", e))?,
        billing_cycle: row
            .try_get("billing_cycle")
            .map_err(|e| col_err("billing_cycle", e))?,
        price_display: row
            .try_get("price_display")
            .map_err(|e| col_err("price_display", e))?,
        previous_price_amount_cents: row
            .try_get("previous_price_amount_cents")
            .map_err(|e| col_err("previous_price_amount_cents", e))?,
        lowest_price_amount_cents: row
            .try_get("lowest_price_amount_cents")
            .map_err(|e| col_err("lowest_price_amount_cents", e))?,
        highest_price_amount_cents: row
            .try_get("highest_price_amount_cents")
            .map_err(|e| col_err("highest_price_amount_cents", e))?,
        price_alert_enabled: row
            .try_get("price_alert_enabled")
            .map_err(|e| col_err("price_alert_enabled", e))?,
        target_price_cents: row
            .try_get("target_price_cents")
            .map_err(|e| col_err("target_price_cents", e))?,
        price_cooldown_secs: row
            .try_get("price_cooldown_secs")
            .map_err(|e| col_err("price_cooldown_secs", e))?,
        last_price_alert_at: row
            .try_get("last_price_alert_at")
            .map_err(|e| col_err("last_price_alert_at", e))?,
        order_url: row
            .try_get("order_url")
            .map_err(|e| col_err("order_url", e))?,
        custom_order_url: row
            .try_get("custom_order_url")
            .map_err(|e| col_err("custom_order_url", e))?,
        store_url: row
            .try_get("store_url")
            .map_err(|e| col_err("store_url", e))?,
        last_seen_at: row
            .try_get("last_seen_at")
            .map_err(|e| col_err("last_seen_at", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| col_err("created_at", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| col_err("updated_at", e))?,
    })
}

fn parse_price_history_row(row: &PgRow) -> Result<PriceHistoryEntry, CoreError> {
    Ok(PriceHistoryEntry {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        target_id: row
            .try_get("target_id")
            .map_err(|e| col_err("target_id", e))?,
        price_amount_cents: row
            .try_get("price_amount_cents")
            .map_err(|e| col_err("price_amount_cents", e))?,
        price_currency: row
            .try_get("price_currency")
            .map_err(|e| col_err("price_currency", e))?,
        billing_cycle: row
            .try_get("billing_cycle")
            .map_err(|e| col_err("billing_cycle", e))?,
        price_display: row
            .try_get("price_display")
            .map_err(|e| col_err("price_display", e))?,
        recorded_at: row
            .try_get("recorded_at")
            .map_err(|e| col_err("recorded_at", e))?,
    })
}

fn parse_stock_event_row(row: &PgRow) -> Result<StockEvent, CoreError> {
    let from_raw: String = row
        .try_get("from_status")
        .map_err(|e| col_err("from_status", e))?;
    let to_raw: String = row
        .try_get("to_status")
        .map_err(|e| col_err("to_status", e))?;
    Ok(StockEvent {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        target_id: row
            .try_get("target_id")
            .map_err(|e| col_err("target_id", e))?,
        from_status: from_raw.parse::<StockStatus>()?,
        to_status: to_raw.parse::<StockStatus>()?,
        reason: row.try_get("reason").map_err(|e| col_err("reason", e))?,
        recorded_at: row
            .try_get("recorded_at")
            .map_err(|e| col_err("recorded_at", e))?,
    })
}

fn parse_promo_row(row: &PgRow) -> Result<PromoCode, CoreError> {
    let scope_raw: String = row
        .try_get("scope_type")
        .map_err(|e| col_err("scope_type", e))?;
    let discount_type_raw: Option<String> = row
        .try_get("discount_type")
        .map_err(|e| col_err("discount_type", e))?;
    let discount_type = discount_type_raw
        .as_deref()
        .map(str::parse::<PromoDiscountType>)
        .transpose()?;
    Ok(PromoCode {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        scope_type: scope_raw.parse::<PromoScopeType>()?,
        vendor_slug: row
            .try_get("vendor_slug")
            .map_err(|e| col_err("vendor_slug", e))?,
        group_id: row
            .try_get("group_id")
            .map_err(|e| col_err("group_id", e))?,
        target_id: row
            .try_get("target_id")
            .map_err(|e| col_err("target_id", e))?,
        code: row.try_get("code").map_err(|e| col_err("code", e))?,
        discount_label: row
            .try_get("discount_label")
            .map_err(|e| col_err("discount_label", e))?,
        discount_type,
        discount_value: row
            .try_get("discount_value")
            .map_err(|e| col_err("discount_value", e))?,
        notes: row.try_get("notes").map_err(|e| col_err("notes", e))?,
        expires_at: row
            .try_get("expires_at")
            .map_err(|e| col_err("expires_at", e))?,
        enabled: row.try_get("enabled").map_err(|e| col_err("enabled", e))?,
        created_at: row
            .try_get("created_at")
            .map_err(|e| col_err("created_at", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| col_err("updated_at", e))?,
    })
}

fn parse_notification_setting_row(row: &PgRow) -> Result<NotificationSettingsRecord, CoreError> {
    let channel_raw: String = row
        .try_get("channel_type")
        .map_err(|e| col_err("channel_type", e))?;
    Ok(NotificationSettingsRecord {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        channel_type: channel_raw.parse::<NotificationChannelType>()?,
        enabled: row.try_get("enabled").map_err(|e| col_err("enabled", e))?,
        config_encrypted: row
            .try_get("config_encrypted")
            .map_err(|e| col_err("config_encrypted", e))?,
        config_hint: row
            .try_get("config_hint")
            .map_err(|e| col_err("config_hint", e))?,
        updated_by: row
            .try_get("updated_by")
            .map_err(|e| col_err("updated_by", e))?,
        updated_at: row
            .try_get("updated_at")
            .map_err(|e| col_err("updated_at", e))?,
    })
}

fn parse_audit_log_row(row: &PgRow) -> Result<AuditLogEntry, CoreError> {
    let channel_raw: Option<String> = row
        .try_get("channel_type")
        .map_err(|e| col_err("channel_type", e))?;
    let channel_type = channel_raw
        .map(|s| s.parse::<NotificationChannelType>())
        .transpose()?;
    let Json(metadata): Json<serde_json::Value> = row
        .try_get("metadata")
        .map_err(|e| col_err("metadata", e))?;
    Ok(AuditLogEntry {
        id: row.try_get("id").map_err(|e| col_err("id", e))?,
        event_type: row
            .try_get("event_type")
            .map_err(|e| col_err("event_type", e))?,
        channel_type,
        vendor_slug: row
            .try_get("vendor_slug")
            .map_err(|e| col_err("vendor_slug", e))?,
        group_id: row
            .try_get("group_id")
            .map_err(|e| col_err("group_id", e))?,
        target_id: row
            .try_get("target_id")
            .map_err(|e| col_err("target_id", e))?,
        actor_sub: row
            .try_get("actor_sub")
            .map_err(|e| col_err("actor_sub", e))?,
        recipient_summary: row
            .try_get("recipient_summary")
            .map_err(|e| col_err("recipient_summary", e))?,
        status: row.try_get("status").map_err(|e| col_err("status", e))?,
        message: row.try_get("message").map_err(|e| col_err("message", e))?,
        metadata,
        created_at: row
            .try_get("created_at")
            .map_err(|e| col_err("created_at", e))?,
    })
}
