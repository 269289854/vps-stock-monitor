//! Monitor group, target, history/events/price-history merge, and trigger endpoints.

use std::collections::HashSet;
use std::str::FromStr;

use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Deserializer};
use uuid::Uuid;
use vsm_core::cache::write_behind::group_matches_q;
use vsm_core::domain::{
    MonitorGroup, NewPriceHistoryEntry, NewStockEvent, PriceHistoryEntry, RouteType, StockEvent,
    StockStatus, TargetFilterQuery, TargetHistoryResponse, TargetView, UpdateTargetCmd,
};
use vsm_core::error::CoreError;

use crate::api::error::{parse_uuid, ApiError, ApiJson, ApiQuery, OptionalApiJson, RequestId};
use crate::auth::AuthenticatedAdmin;
use crate::state::{AppState, DiscoveryTriggerSummary, ProbeTriggerSummary, PromoHotCache};

const DEFAULT_HISTORY_LIMIT: usize = 200;
const MAX_HISTORY_LIMIT: usize = 1000;

/// Query parameters for `GET /api/v1/groups`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupsQueryParams {
    #[serde(alias = "vendor_slug")]
    pub vendor_slug: Option<String>,
    pub q: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_from_str")]
    pub offset: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_opt_from_str")]
    pub limit: Option<usize>,
}

/// Query parameters for `GET /api/v1/targets`, accepting both `camelCase` and `snake_case`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFilterQueryParams {
    #[serde(alias = "vendor_slug")]
    pub vendor_slug: Option<String>,
    #[serde(default, alias = "group_id", deserialize_with = "deserialize_opt_uuid")]
    pub group_id: Option<Uuid>,
    #[serde(alias = "region_code")]
    pub region_code: Option<String>,
    #[serde(
        default,
        alias = "route_type",
        deserialize_with = "deserialize_opt_from_str"
    )]
    pub route_type: Option<RouteType>,
    #[serde(
        default,
        alias = "china_optimized",
        deserialize_with = "deserialize_opt_bool"
    )]
    pub china_optimized: Option<bool>,
    #[serde(
        default,
        alias = "stock_status",
        deserialize_with = "deserialize_opt_from_str"
    )]
    pub stock_status: Option<StockStatus>,
    pub tag: Option<String>,
    pub q: Option<String>,
    #[serde(default, deserialize_with = "deserialize_opt_from_str")]
    pub offset: Option<usize>,
    #[serde(default, deserialize_with = "deserialize_opt_from_str")]
    pub limit: Option<usize>,
}

impl From<TargetFilterQueryParams> for TargetFilterQuery {
    fn from(params: TargetFilterQueryParams) -> Self {
        Self {
            vendor_slug: params
                .vendor_slug
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            group_id: params.group_id,
            region_code: params
                .region_code
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            route_type: params.route_type,
            china_optimized: params.china_optimized,
            stock_status: params.stock_status,
            tag: params
                .tag
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            q: params
                .q
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        }
    }
}

/// Optional query parameters for `GET /api/v1/targets/{id}/{history,events,price-history}`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryQueryParams {
    pub limit: Option<usize>,
}

/// Optional request body for `POST /api/v1/probes/trigger`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TriggerProbeRequest {
    #[serde(alias = "group_id")]
    pub group_id: Option<Uuid>,
}

const MAX_PAGE_LIMIT: usize = 200;

fn paginate_vec<T>(items: Vec<T>, offset: Option<usize>, limit: Option<usize>) -> (Vec<T>, usize) {
    let total = items.len();
    if offset.is_none() && limit.is_none() {
        return (items, total);
    }
    let start = offset.unwrap_or(0).min(total);
    let take = limit
        .map(|l| l.clamp(1, MAX_PAGE_LIMIT))
        .unwrap_or_else(|| total.saturating_sub(start));
    let sliced = items.into_iter().skip(start).take(take).collect();
    (sliced, total)
}

fn total_count_headers(total: usize) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let count = u64::try_from(total).unwrap_or(u64::MAX);
    headers.insert(
        HeaderName::from_static("x-total-count"),
        HeaderValue::from(count),
    );
    headers
}

/// `GET /api/v1/groups` — reads monitored groups directly from Redis/L1 hot state (0 PG queries).
pub async fn list_groups(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    ApiQuery(query): ApiQuery<GroupsQueryParams>,
) -> Result<(HeaderMap, Json<Vec<MonitorGroup>>), ApiError> {
    let vendor_slug = query
        .vendor_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let q_needle = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let mut groups = state
        .write_behind
        .list_groups_hot()
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    if groups.is_empty() {
        let pg_groups = state
            .repos
            .groups
            .list_groups(None)
            .await
            .map_err(|err| ApiError::new(&req_id.0, err))?;
        if !pg_groups.is_empty() {
            let pg_targets = state
                .repos
                .targets
                .list_targets(&TargetFilterQuery::default())
                .await
                .map_err(|err| ApiError::new(&req_id.0, err))?;
            if let Err(err) = state
                .write_behind
                .warmup_if_empty(&pg_groups, &pg_targets)
                .await
            {
                tracing::warn!(
                    error = %err,
                    "failed to re-warm WriteBehindStore from PG in list_groups"
                );
            }
            groups = pg_groups;
        }
    }
    if let Some(slug) = vendor_slug {
        groups.retain(|g| g.vendor_slug == slug);
    }
    if let Some(needle) = q_needle {
        groups.retain(|g| group_matches_q(g, needle));
    }
    let (paged, total) = paginate_vec(groups, query.offset, query.limit);
    Ok((total_count_headers(total), Json(paged)))
}

/// `GET /api/v1/targets` — reads targets directly from Redis/L1 hot state (0 PG queries),
/// enriched with `isAllTimeLow` and active 3-tier `activePromos`.
pub async fn list_targets(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    ApiQuery(params): ApiQuery<TargetFilterQueryParams>,
) -> Result<(HeaderMap, Json<Vec<TargetView>>), ApiError> {
    let offset = params.offset;
    let limit = params.limit;
    let filter: TargetFilterQuery = params.into();
    let mut targets = state
        .write_behind
        .list_targets_hot(&filter)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    if targets.is_empty() {
        let is_unfiltered_empty = if filter == TargetFilterQuery::default() {
            true
        } else {
            state
                .write_behind
                .list_targets_hot(&TargetFilterQuery::default())
                .await
                .map_err(|err| ApiError::new(&req_id.0, err))?
                .is_empty()
        };
        if is_unfiltered_empty {
            let pg_targets = state
                .repos
                .targets
                .list_targets(&TargetFilterQuery::default())
                .await
                .map_err(|err| ApiError::new(&req_id.0, err))?;
            if !pg_targets.is_empty() {
                let pg_groups = state
                    .repos
                    .groups
                    .list_groups(None)
                    .await
                    .map_err(|err| ApiError::new(&req_id.0, err))?;
                if let Err(err) = state
                    .write_behind
                    .warmup_if_empty(&pg_groups, &pg_targets)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        "failed to re-warm WriteBehindStore from PG in list_targets"
                    );
                }
                targets = state
                    .repos
                    .targets
                    .list_targets(&filter)
                    .await
                    .map_err(|err| ApiError::new(&req_id.0, err))?;
            }
        }
    }
    let (paged_targets, total) = paginate_vec(targets, offset, limit);
    let promos = state
        .promo_cache
        .get_or_load(state.repos.promos.as_ref())
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let now = Utc::now();
    let views: Vec<TargetView> = paged_targets
        .into_iter()
        .map(|target| {
            let is_all_time_low = target.is_all_time_low();
            let active_promos = PromoHotCache::aggregate_for_target(
                &promos,
                &target.vendor_slug,
                target.group_id,
                target.id,
                now,
            );
            TargetView {
                target,
                is_all_time_low,
                active_promos,
            }
        })
        .collect();
    Ok((total_count_headers(total), Json(views)))
}

/// `PATCH /api/v1/targets/{id}` — writes user-editable fields directly to PG,
/// sync-updates Redis hot state, and returns the updated `TargetView`.
pub async fn update_target(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
    ApiJson(cmd): ApiJson<UpdateTargetCmd>,
) -> Result<Json<TargetView>, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    let _patch_guard = state.server_write_behind.lock_target_patch().await;
    let updated_from_pg = state
        .repos
        .targets
        .update_target_user_fields(id, cmd)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let merged = match state
        .write_behind
        .patch_target_user_fields_hot(&updated_from_pg)
        .await
    {
        Ok(m) => m,
        Err(err) => {
            tracing::warn!(
                target_id = %updated_from_pg.id,
                error = %err,
                "failed to sync updated target to WriteBehindStore"
            );
            updated_from_pg
        }
    };
    drop(_patch_guard);

    let promos = state
        .promo_cache
        .get_or_load(state.repos.promos.as_ref())
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    let now = Utc::now();
    let is_all_time_low = merged.is_all_time_low();
    let active_promos = PromoHotCache::aggregate_for_target(
        &promos,
        &merged.vendor_slug,
        merged.group_id,
        merged.id,
        now,
    );
    Ok(Json(TargetView {
        target: merged,
        is_all_time_low,
        active_promos,
    }))
}

/// `GET /api/v1/targets/{id}/history` — merges PG flushed history with Redis unflushed
/// buffer queues (deduplicated & reverse-chronological).
pub async fn get_target_history(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryQueryParams>,
) -> Result<Json<TargetHistoryResponse>, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    ensure_target_exists(&state, id)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let limit = query
        .limit
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT);

    let (price_history, stock_events) = tokio::try_join!(
        load_merged_price_history(&state, id, limit),
        load_merged_stock_events(&state, id, limit),
    )
    .map_err(|err| ApiError::new(&req_id.0, err))?;

    Ok(Json(TargetHistoryResponse {
        target_id: id,
        price_history,
        stock_events,
    }))
}

/// `GET /api/v1/targets/{id}/events` — merges PG flushed stock events with Redis unflushed
/// stock event buffer queue (deduplicated & reverse-chronological).
pub async fn get_target_events(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryQueryParams>,
) -> Result<Json<Vec<StockEvent>>, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    ensure_target_exists(&state, id)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let limit = query
        .limit
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT);
    let events = load_merged_stock_events(&state, id, limit)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(events))
}

/// `GET /api/v1/targets/{id}/price-history` — merges PG flushed price history with Redis
/// unflushed price history buffer queue (deduplicated & reverse-chronological).
pub async fn get_target_price_history(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    Path(raw_id): Path<String>,
    ApiQuery(query): ApiQuery<HistoryQueryParams>,
) -> Result<Json<Vec<PriceHistoryEntry>>, ApiError> {
    let id = parse_uuid(&raw_id, "id").map_err(|err| ApiError::new(&req_id.0, err))?;
    ensure_target_exists(&state, id)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let limit = query
        .limit
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT);
    let history = load_merged_price_history(&state, id, limit)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(history))
}

/// `POST /api/v1/probes/trigger` — manually triggers a single group or full staggered probe.
pub async fn trigger_probe(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    OptionalApiJson(req): OptionalApiJson<TriggerProbeRequest>,
) -> Result<Json<ProbeTriggerSummary>, ApiError> {
    let summary = state
        .scheduler
        .trigger_probe(req.group_id)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(summary))
}

/// `POST /api/v1/discovery/trigger` — manually triggers vendor catalog discovery sync.
pub async fn trigger_discovery(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
) -> Result<Json<DiscoveryTriggerSummary>, ApiError> {
    let summary = state
        .scheduler
        .trigger_discovery()
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;
    Ok(Json(summary))
}

async fn ensure_target_exists(state: &AppState, target_id: Uuid) -> Result<(), CoreError> {
    let hot = state
        .write_behind
        .list_targets_hot(&TargetFilterQuery::default())
        .await?;
    if hot.iter().any(|t| t.id == target_id) {
        return Ok(());
    }
    if state
        .repos
        .targets
        .get_target_by_id(target_id)
        .await?
        .is_some()
    {
        return Ok(());
    }
    Err(CoreError::NotFound(format!(
        "monitor target {target_id} not found"
    )))
}

async fn load_merged_price_history(
    state: &AppState,
    target_id: Uuid,
    limit: usize,
) -> Result<Vec<PriceHistoryEntry>, CoreError> {
    let (pg_entries, pending_entries) = tokio::try_join!(
        state
            .repos
            .price_history
            .list_price_history(target_id, limit),
        state.write_behind.get_pending_price_history(target_id),
    )?;
    Ok(merge_price_history(pg_entries, pending_entries, limit))
}

async fn load_merged_stock_events(
    state: &AppState,
    target_id: Uuid,
    limit: usize,
) -> Result<Vec<StockEvent>, CoreError> {
    let (pg_events, pending_events) = tokio::try_join!(
        state.repos.stock_events.list_stock_events(target_id, limit),
        state.write_behind.get_pending_stock_events(target_id),
    )?;
    Ok(merge_stock_events(pg_events, pending_events, limit))
}

fn merge_price_history(
    pg_entries: Vec<PriceHistoryEntry>,
    pending_entries: Vec<NewPriceHistoryEntry>,
    limit: usize,
) -> Vec<PriceHistoryEntry> {
    let mut seen: HashSet<(DateTime<Utc>, i64, String, String, String)> =
        HashSet::with_capacity(pg_entries.len() + pending_entries.len());
    let mut merged = Vec::with_capacity(pg_entries.len() + pending_entries.len());

    for entry in pg_entries {
        let key = (
            entry.recorded_at,
            entry.price_amount_cents,
            entry.price_currency.clone(),
            entry.billing_cycle.clone(),
            entry.price_display.clone(),
        );
        if seen.insert(key) {
            merged.push(entry);
        }
    }

    let pending_len = pending_entries.len();
    for (idx, pending) in pending_entries.into_iter().enumerate() {
        let key = (
            pending.recorded_at,
            pending.price_amount_cents,
            pending.price_currency.clone(),
            pending.billing_cycle.clone(),
            pending.price_display.clone(),
        );
        if seen.insert(key) {
            let synthetic_id = -i64::try_from(pending_len.saturating_sub(idx).max(1)).unwrap_or(1);
            merged.push(PriceHistoryEntry {
                id: synthetic_id,
                target_id: pending.target_id,
                price_amount_cents: pending.price_amount_cents,
                price_currency: pending.price_currency,
                billing_cycle: pending.billing_cycle,
                price_display: pending.price_display,
                recorded_at: pending.recorded_at,
            });
        }
    }

    merged.sort_by(|a, b| {
        let a_pending = a.id < 0;
        let b_pending = b.id < 0;
        b.recorded_at
            .cmp(&a.recorded_at)
            .then(b_pending.cmp(&a_pending))
            .then(b.id.cmp(&a.id))
    });
    merged.truncate(limit);
    merged
}

fn merge_stock_events(
    pg_events: Vec<StockEvent>,
    pending_events: Vec<NewStockEvent>,
    limit: usize,
) -> Vec<StockEvent> {
    let mut seen: HashSet<(DateTime<Utc>, StockStatus, StockStatus, Option<String>)> =
        HashSet::with_capacity(pg_events.len() + pending_events.len());
    let mut merged = Vec::with_capacity(pg_events.len() + pending_events.len());

    for ev in pg_events {
        let key = (
            ev.recorded_at,
            ev.from_status,
            ev.to_status,
            ev.reason.clone(),
        );
        if seen.insert(key) {
            merged.push(ev);
        }
    }

    let pending_len = pending_events.len();
    for (idx, pending) in pending_events.into_iter().enumerate() {
        let key = (
            pending.recorded_at,
            pending.from_status,
            pending.to_status,
            pending.reason.clone(),
        );
        if seen.insert(key) {
            let synthetic_id = -i64::try_from(pending_len.saturating_sub(idx).max(1)).unwrap_or(1);
            merged.push(StockEvent {
                id: synthetic_id,
                target_id: pending.target_id,
                from_status: pending.from_status,
                to_status: pending.to_status,
                reason: pending.reason,
                recorded_at: pending.recorded_at,
            });
        }
    }

    merged.sort_by(|a, b| {
        let a_pending = a.id < 0;
        let b_pending = b.id < 0;
        b.recorded_at
            .cmp(&a.recorded_at)
            .then(b_pending.cmp(&a_pending))
            .then(b.id.cmp(&a.id))
    });
    merged.truncate(limit);
    merged
}

fn deserialize_opt_uuid<'de, D>(deserializer: D) -> Result<Option<Uuid>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => Uuid::parse_str(raw)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

fn deserialize_opt_bool<'de, D>(deserializer: D) -> Result<Option<bool>, D::Error>
where
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => match raw.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(Some(true)),
            "false" | "0" | "no" => Ok(Some(false)),
            _ => Err(serde::de::Error::custom(format!(
                "invalid boolean query value '{raw}'"
            ))),
        },
    }
}

fn deserialize_opt_from_str<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: FromStr,
    T::Err: std::fmt::Display,
    D: Deserializer<'de>,
{
    let opt = Option::<String>::deserialize(deserializer)?;
    match opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(raw) => T::from_str(raw).map(Some).map_err(serde::de::Error::custom),
    }
}
