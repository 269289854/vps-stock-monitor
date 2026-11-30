//! Redis DB 5 cache adapter enforcing `vsm:v1:` key prefix and positive integer `EX` TTL.

use std::time::Duration;

use async_trait::async_trait;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, ExistenceCheck, SetExpiry, SetOptions};

use crate::constants::DEFAULT_REDIS_KEY_PREFIX;
use crate::error::CoreError;
use crate::traits::GroupCache;

/// Shared Redis cache client enforcing `vsm:v1:` prefixing and positive `EX` TTLs.
#[derive(Clone)]
pub struct RedisGroupCache {
    manager: ConnectionManager,
    key_prefix: String,
}

pub(crate) fn normalize_key_prefix(key_prefix: &str) -> String {
    let trimmed = key_prefix.trim();
    if trimmed.is_empty() {
        return DEFAULT_REDIS_KEY_PREFIX.to_owned();
    }
    let with_prefix = if trimmed == "vsm:v1" {
        DEFAULT_REDIS_KEY_PREFIX.to_owned()
    } else if trimmed.starts_with(DEFAULT_REDIS_KEY_PREFIX) {
        trimmed.to_owned()
    } else {
        format!("{DEFAULT_REDIS_KEY_PREFIX}{trimmed}")
    };
    if with_prefix.ends_with(':') {
        with_prefix
    } else {
        format!("{with_prefix}:")
    }
}

impl RedisGroupCache {
    /// Connects a `redis::aio::ConnectionManager` and normalizes the `vsm:v1:` prefix.
    pub async fn connect(redis_url: &str, key_prefix: &str) -> Result<Self, CoreError> {
        let client = redis::Client::open(redis_url)
            .map_err(|err| CoreError::InvalidConfig(format!("invalid Redis URL: {err}")))?;
        let manager = ConnectionManager::new(client)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis connection failed: {err}")))?;
        Ok(Self {
            manager,
            key_prefix: normalize_key_prefix(key_prefix),
        })
    }

    /// Returns the enforced Redis key prefix.
    #[must_use]
    pub fn key_prefix(&self) -> &str {
        &self.key_prefix
    }

    /// Normalizes any TTL into a positive integer second count (`>= 1`) for `EX`.
    #[must_use]
    pub fn positive_ex_secs(ttl: Duration) -> u64 {
        ttl.as_secs().max(1)
    }

    /// Formats a Redis key guaranteeing the `vsm:v1:` prefix without double-prefixing.
    #[must_use]
    pub fn format_key(&self, key: &str) -> String {
        if key.starts_with(&self.key_prefix) || key.starts_with(DEFAULT_REDIS_KEY_PREFIX) {
            key.to_owned()
        } else {
            format!("{}{key}", self.key_prefix)
        }
    }

    /// Clones the underlying `ConnectionManager` handle.
    #[must_use]
    pub fn connection_manager(&self) -> ConnectionManager {
        self.manager.clone()
    }

    /// Reads an optional UTF-8 string value from Redis (`GET`).
    pub async fn get_string(&self, key: &str) -> Result<Option<String>, CoreError> {
        let full_key = self.format_key(key);
        let mut conn = self.manager.clone();
        conn.get::<_, Option<String>>(&full_key)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis GET '{full_key}' failed: {err}")))
    }

    /// Writes a UTF-8 string value with a mandatory positive integer `EX` TTL (`SET EX`).
    pub async fn set_string_ex(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<(), CoreError> {
        let full_key = self.format_key(key);
        let ttl_secs = Self::positive_ex_secs(ttl);
        let opts = SetOptions::default().with_expiration(SetExpiry::EX(ttl_secs));
        let mut conn = self.manager.clone();
        conn.set_options::<_, _, ()>(&full_key, value, opts)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis SET EX '{full_key}' failed: {err}")))
    }

    /// Atomically sets a key only if absent with positive integer `EX` TTL (`SET NX EX`).
    pub async fn set_nx_ex(
        &self,
        key: &str,
        value: &str,
        ttl: Duration,
    ) -> Result<bool, CoreError> {
        let full_key = self.format_key(key);
        let ttl_secs = Self::positive_ex_secs(ttl);
        let opts = SetOptions::default()
            .conditional_set(ExistenceCheck::NX)
            .with_expiration(SetExpiry::EX(ttl_secs));
        let mut conn = self.manager.clone();
        let reply: Option<String> =
            conn.set_options(&full_key, value, opts)
                .await
                .map_err(|err| {
                    CoreError::Upstream(format!("Redis SET NX EX '{full_key}' failed: {err}"))
                })?;
        Ok(reply.is_some())
    }

    /// Deletes a key from Redis (`DEL`).
    pub async fn delete_key(&self, key: &str) -> Result<(), CoreError> {
        let full_key = self.format_key(key);
        let mut conn = self.manager.clone();
        conn.del::<_, ()>(&full_key)
            .await
            .map_err(|err| CoreError::Upstream(format!("Redis DEL '{full_key}' failed: {err}")))
    }
}

#[async_trait]
impl GroupCache for RedisGroupCache {
    async fn get_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
    ) -> Result<Option<String>, CoreError> {
        let key = format!("group_hash:{vendor_slug}:{external_gid}");
        self.get_string(&key).await
    }

    async fn set_group_hash(
        &self,
        vendor_slug: &str,
        external_gid: &str,
        sha256_hex: &str,
        ttl: Duration,
    ) -> Result<(), CoreError> {
        let key = format!("group_hash:{vendor_slug}:{external_gid}");
        self.set_string_ex(&key, sha256_hex, ttl).await
    }

    async fn try_acquire_cooldown(&self, key: &str, ttl: Duration) -> Result<bool, CoreError> {
        self.set_nx_ex(key, "1", ttl).await
    }

    async fn clear_cooldown(&self, key: &str) -> Result<(), CoreError> {
        self.delete_key(key).await
    }

    async fn acquire_singleflight_lock(&self, key: &str, ttl: Duration) -> Result<bool, CoreError> {
        self.set_nx_ex(key, "1", ttl).await
    }

    async fn release_singleflight_lock(&self, key: &str) -> Result<(), CoreError> {
        self.delete_key(key).await
    }
}
