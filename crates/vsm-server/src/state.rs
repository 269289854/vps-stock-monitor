//! Shared application state, hot promo cache, and scheduler trigger boundary.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::extract::FromRef;
use chrono::{DateTime, Utc};
use serde::Serialize;
use tokio::sync::RwLock;
use uuid::Uuid;
use vsm_core::adapter::VendorRegistry;
use vsm_core::cache::redis::RedisGroupCache;
use vsm_core::cache::WB_HOT_TTL_SECS;
use vsm_core::crypto::EnvelopeCipher;
use vsm_core::domain::{AggregatedPromo, PromoCode, PromoScopeType};
use vsm_core::error::CoreError;
use vsm_core::events::MonitorEventBus;
use vsm_core::notifiers::NotifierRegistry;
use vsm_core::traits::{GroupCache, PollingStrategy, PromoRepository};
use vsm_core::WriteBehindStore;

use crate::auth::HybridAuthService;
use crate::config::ServerConfig;
use crate::flusher::PgWriteBehindFlusher;
use crate::repo::Repositories;
use crate::write_behind::ServerWriteBehindStore;

const PROMO_CACHE_KEY: &str = "wb:promos";

/// Summary returned by manual or scheduled probe executions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeTriggerSummary {
    pub probed_groups: usize,
    pub updated_groups: usize,
    pub unchanged_groups: usize,
    pub failed_groups: usize,
}

/// Summary returned by manual or scheduled catalog discovery executions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryTriggerSummary {
    pub vendors_scanned: usize,
    pub groups_discovered: usize,
}

/// Trigger boundary separating REST handlers from the background scheduler.
#[async_trait]
pub trait SchedulerTrigger: Send + Sync {
    async fn trigger_probe(&self, group_id: Option<Uuid>)
        -> Result<ProbeTriggerSummary, CoreError>;
    async fn trigger_discovery(&self) -> Result<DiscoveryTriggerSummary, CoreError>;
}

/// No-op/unavailable scheduler trigger used when background loops are not attached.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnavailableSchedulerTrigger;

#[async_trait]
impl SchedulerTrigger for UnavailableSchedulerTrigger {
    async fn trigger_probe(
        &self,
        _group_id: Option<Uuid>,
    ) -> Result<ProbeTriggerSummary, CoreError> {
        Err(CoreError::Internal(
            "scheduler is not attached in this server instance".to_owned(),
        ))
    }

    async fn trigger_discovery(&self) -> Result<DiscoveryTriggerSummary, CoreError> {
        Err(CoreError::Internal(
            "scheduler is not attached in this server instance".to_owned(),
        ))
    }
}

/// L1 + Redis `DB 5` hot cache for 3-tier `promo_codes`, keeping `GET /api/v1/targets`
/// free of PostgreSQL queries on the read path while staying synced on promo CRUD.
pub struct PromoHotCache {
    l1: RwLock<Option<Vec<PromoCode>>>,
    redis: Option<Arc<RedisGroupCache>>,
}

impl PromoHotCache {
    /// Creates a new `PromoHotCache` backed by optional Redis `DB 5`.
    #[must_use]
    pub fn new(redis: Option<Arc<RedisGroupCache>>) -> Self {
        Self {
            l1: RwLock::new(None),
            redis,
        }
    }

    /// Returns cached promo codes from L1/Redis, falling back to PG once on cold miss.
    pub async fn get_or_load(
        &self,
        repo: &dyn PromoRepository,
    ) -> Result<Vec<PromoCode>, CoreError> {
        {
            let guard = self.l1.read().await;
            if let Some(ref cached) = *guard {
                return Ok(cached.clone());
            }
        }

        if let Some(ref redis) = self.redis {
            match redis.get_string(PROMO_CACHE_KEY).await {
                Ok(Some(raw)) => {
                    if let Ok(parsed) = serde_json::from_str::<Vec<PromoCode>>(&raw) {
                        let mut guard = self.l1.write().await;
                        *guard = Some(parsed.clone());
                        return Ok(parsed);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "Redis PromoHotCache get failed; falling back to PG");
                }
            }
        }

        let promos = repo.list_promos().await?;
        self.set_all(promos.clone()).await;
        Ok(promos)
    }

    /// Reloads all promo codes from PG and updates L1 + Redis hot cache.
    pub async fn refresh(&self, repo: &dyn PromoRepository) -> Result<(), CoreError> {
        let promos = repo.list_promos().await?;
        self.set_all(promos).await;
        Ok(())
    }

    /// Replaces the cached promo list in L1 and best-effort in Redis with positive `EX` TTL.
    pub async fn set_all(&self, promos: Vec<PromoCode>) {
        {
            let mut guard = self.l1.write().await;
            *guard = Some(promos.clone());
        }
        if let Some(ref redis) = self.redis {
            if let Ok(json) = serde_json::to_string(&promos) {
                let ttl = Duration::from_secs(u64::try_from(WB_HOT_TTL_SECS).unwrap_or(86_400));
                if let Err(err) = redis.set_string_ex(PROMO_CACHE_KEY, &json, ttl).await {
                    tracing::warn!(error = %err, "Redis PromoHotCache set failed; L1 updated");
                }
            }
        }
    }

    /// Computes active 3-tier aggregated promos for a target from a cached promo slice.
    #[must_use]
    pub fn aggregate_for_target(
        promos: &[PromoCode],
        vendor_slug: &str,
        group_id: Uuid,
        target_id: Uuid,
        now: DateTime<Utc>,
    ) -> Vec<AggregatedPromo> {
        let mut matching: Vec<&PromoCode> = promos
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

        matching.into_iter().map(AggregatedPromo::from).collect()
    }
}

/// Shared Axum application state cloned per request.
#[derive(Clone)]
pub struct AppState {
    pub config: Arc<ServerConfig>,
    pub repos: Repositories,
    pub cipher: Arc<EnvelopeCipher>,
    pub cache: Arc<dyn GroupCache>,
    pub redis_cache: Option<Arc<RedisGroupCache>>,
    pub write_behind: Arc<dyn WriteBehindStore>,
    pub server_write_behind: Arc<ServerWriteBehindStore>,
    pub flusher: Arc<PgWriteBehindFlusher>,
    pub promo_cache: Arc<PromoHotCache>,
    pub registry: Arc<VendorRegistry>,
    pub notifiers: Arc<NotifierRegistry>,
    pub polling: Arc<dyn PollingStrategy>,
    pub event_bus: MonitorEventBus,
    pub auth: Arc<HybridAuthService>,
    pub http: reqwest::Client,
    pub scheduler: Arc<dyn SchedulerTrigger>,
}

impl FromRef<AppState> for Arc<HybridAuthService> {
    fn from_ref(state: &AppState) -> Self {
        Arc::clone(&state.auth)
    }
}
