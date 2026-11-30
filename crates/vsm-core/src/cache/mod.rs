//! Tiered L1 in-memory + L2 Redis cache and singleflight coordination.

pub mod redis;
pub mod write_behind;

pub use write_behind::{
    InMemoryWriteBehindStore, RedisWriteBehindStore, WriteBehindKeys, WB_DIRTY_QUEUE_TTL_SECS,
    WB_HOT_TTL_SECS, WB_QUEUE_MAX_LEN, WB_USER_DEFAULT_TTL_SECS,
};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::constants::DEFAULT_REDIS_KEY_PREFIX;
use crate::error::CoreError;
use crate::traits::GroupCache;

use self::redis::{normalize_key_prefix, RedisGroupCache};

#[derive(Debug, Clone)]
struct CacheEntry {
    value: String,
    expires_at: Instant,
}

/// In-process L1 cache with optional Redis L2 backing and automatic degradation.
pub struct TieredGroupCache {
    key_prefix: String,
    l1_hashes: Mutex<HashMap<String, CacheEntry>>,
    l1_cooldowns: Mutex<HashMap<String, Instant>>,
    l1_locks: Mutex<HashMap<String, Instant>>,
    l2: Option<Arc<RedisGroupCache>>,
}

impl TieredGroupCache {
    /// Creates a new `TieredGroupCache` enforcing the `vsm:v1:` key prefix.
    #[must_use]
    pub fn new(key_prefix: impl Into<String>, l2: Option<Arc<RedisGroupCache>>) -> Self {
        let candidate = key_prefix.into();
        let normalized = normalize_key_prefix(&candidate);
        Self {
            key_prefix: normalized,
            l1_hashes: Mutex::new(HashMap::new()),
            l1_cooldowns: Mutex::new(HashMap::new()),
            l1_locks: Mutex::new(HashMap::new()),
            l2,
        }
    }

    /// Formats a scoped group-hash cache key.
    #[must_use]
    pub fn group_hash_key(&self, vendor_slug: &str, external_gid: &str) -> String {
        format!("{}group_hash:{vendor_slug}:{external_gid}", self.key_prefix)
    }

    /// Formats an arbitrary key ensuring `vsm:v1:` prefix without double-prefixing.
    #[must_use]
    pub fn format_key(&self, key: &str) -> String {
        if key.starts_with(&self.key_prefix) || key.starts_with(DEFAULT_REDIS_KEY_PREFIX) {
            key.to_owned()
        } else {
            format!("{}{key}", self.key_prefix)
        }
    }

    /// Returns the configured key prefix.
    #[must_use]
    pub fn key_prefix(&self) -> &str {
        &self.key_prefix
    }

    /// Returns whether an L2 Redis client is configured.
    #[must_use]
    pub fn has_l2(&self) -> bool {
        self.l2.is_some()
    }
}

#[async_trait]
impl GroupCache for TieredGroupCache {
    async fn get_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<String>, CoreError> {
        let key = self.group_hash_key(vendor_slug, external_gid);
        let now = Instant::now();
        {
            let mut guard = self.l1_hashes.lock().await;
            if let Some(entry) = guard.get(&key) {
                if entry.expires_at > now {
                    return Ok(Some(entry.value.clone()));
                }
                guard.remove(&key);
            }
        }

        if let Some(l2) = &self.l2 {
            match l2.get_string(&key).await {
                Ok(Some(value)) => {
                    let mut guard = self.l1_hashes.lock().await;
                    guard.insert(
                        key,
                        CacheEntry {
                            value: value.clone(),
                            expires_at: Instant::now() + Duration::from_secs(300),
                        },
                    );
                    return Ok(Some(value));
                }
                Ok(None) => return Ok(None),
                Err(err) => {
                    tracing::warn!(
                        key = %key,
                        error = %err,
                        "Redis L2 get_group_hash failed; degrading transparently to L1"
                    );
                }
            }
        }

        Ok(None)
    }

    async fn set_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
        sha256_hex: &str,
        ttl: Duration,
    ) -> Result<(), CoreError> {
        let key = self.group_hash_key(vendor_slug, external_gid);
        let ttl_secs = RedisGroupCache::positive_ex_secs(ttl);
        let normalized_ttl = Duration::from_secs(ttl_secs);
        let expires_at = Instant::now() + normalized_ttl;
        {
            let mut guard = self.l1_hashes.lock().await;
            guard.insert(
                key.clone(),
                CacheEntry {
                    value: sha256_hex.to_owned(),
                    expires_at,
                },
            );
        }

        if let Some(l2) = &self.l2 {
            if let Err(err) = l2.set_string_ex(&key, sha256_hex, normalized_ttl).await {
                tracing::warn!(
                    key = %key,
                    error = %err,
                    "Redis L2 set_group_hash failed; continuing with L1"
                );
            }
        }

        Ok(())
    }

    async fn try_acquire_cooldown(&self, key: &str, ttl: Duration) -> Result<bool, CoreError> {
        let full_key = self.format_key(key);
        let ttl_secs = RedisGroupCache::positive_ex_secs(ttl);
        let normalized_ttl = Duration::from_secs(ttl_secs);
        let now = Instant::now();

        {
            let mut guard = self.l1_cooldowns.lock().await;
            guard.retain(|_, until| *until > now);
            if guard.contains_key(&full_key) {
                return Ok(false);
            }
        }

        if let Some(l2) = &self.l2 {
            match l2.set_nx_ex(&full_key, "1", normalized_ttl).await {
                Ok(acquired) => {
                    if acquired {
                        let mut guard = self.l1_cooldowns.lock().await;
                        guard.insert(full_key, Instant::now() + normalized_ttl);
                    }
                    return Ok(acquired);
                }
                Err(err) => {
                    tracing::warn!(
                        key = %full_key,
                        error = %err,
                        "Redis L2 try_acquire_cooldown failed; degrading transparently to L1"
                    );
                }
            }
        }

        let mut guard = self.l1_cooldowns.lock().await;
        let now_after = Instant::now();
        if let Some(until) = guard.get(&full_key) {
            if *until > now_after {
                return Ok(false);
            }
        }
        guard.insert(full_key, now_after + normalized_ttl);
        Ok(true)
    }

    async fn clear_cooldown(&self, key: &str) -> Result<(), CoreError> {
        let full_key = self.format_key(key);
        {
            let mut guard = self.l1_cooldowns.lock().await;
            guard.remove(&full_key);
        }

        if let Some(l2) = &self.l2 {
            if let Err(err) = l2.delete_key(&full_key).await {
                tracing::warn!(
                    key = %full_key,
                    error = %err,
                    "Redis L2 clear_cooldown failed; continuing"
                );
            }
        }

        Ok(())
    }

    async fn acquire_singleflight_lock(&self, key: &str, ttl: Duration) -> Result<bool, CoreError> {
        let full_key = self.format_key(key);
        let ttl_secs = RedisGroupCache::positive_ex_secs(ttl);
        let normalized_ttl = Duration::from_secs(ttl_secs);
        let now = Instant::now();

        {
            let mut guard = self.l1_locks.lock().await;
            guard.retain(|_, until| *until > now);
            if guard.contains_key(&full_key) {
                return Ok(false);
            }
            guard.insert(full_key.clone(), now + normalized_ttl);
        }

        if let Some(l2) = &self.l2 {
            match l2.set_nx_ex(&full_key, "1", normalized_ttl).await {
                Ok(true) => return Ok(true),
                Ok(false) => {
                    let mut guard = self.l1_locks.lock().await;
                    guard.remove(&full_key);
                    return Ok(false);
                }
                Err(err) => {
                    tracing::warn!(
                        key = %full_key,
                        error = %err,
                        "Redis L2 acquire_singleflight_lock failed; degrading transparently to L1"
                    );
                }
            }
        }

        Ok(true)
    }

    async fn release_singleflight_lock(&self, key: &str) -> Result<(), CoreError> {
        let full_key = self.format_key(key);
        {
            let mut guard = self.l1_locks.lock().await;
            guard.remove(&full_key);
        }

        if let Some(l2) = &self.l2 {
            if let Err(err) = l2.delete_key(&full_key).await {
                tracing::warn!(
                    key = %full_key,
                    error = %err,
                    "Redis L2 release_singleflight_lock failed; continuing"
                );
            }
        }

        Ok(())
    }
}

/// RAII-friendly metadata handle for a singleflight lock key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SingleflightGuard {
    pub key: String,
    pub acquired: bool,
}

impl SingleflightGuard {
    #[must_use]
    pub fn new(key: impl Into<String>, acquired: bool) -> Self {
        Self {
            key: key.into(),
            acquired,
        }
    }
}
