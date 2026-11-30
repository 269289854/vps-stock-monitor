//! Server-local `WriteBehindStore` wrapper mirroring buffered `audit_logs`
//! so `GET /api/v1/alerts` can expose pending alerts before the 10-minute PG flush.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;
use vsm_core::cache::WB_QUEUE_MAX_LEN;
use vsm_core::domain::{
    AuditLogEntry, FlushStatusRecord, MonitorGroup, MonitorTarget, NewAuditLogEntry,
    NewPriceHistoryEntry, NewStockEvent, TargetFilterQuery, UserRecord, WriteBehindBatch,
};
use vsm_core::error::CoreError;
use vsm_core::WriteBehindStore;

/// Maximum number of pending `AuditLogEntry` records retained in the server mirror buffer.
pub const PENDING_AUDIT_LOGS_MAX_LEN: usize = WB_QUEUE_MAX_LEN;

/// Wraps any `WriteBehindStore` (`RedisWriteBehindStore` or `InMemoryWriteBehindStore`),
/// delegating all trait operations while maintaining a bounded mirror of pending
/// `audit_logs` that is cleared atomically when `pop_flush_batch()` drains the batch.
pub struct ServerWriteBehindStore {
    inner: Arc<dyn WriteBehindStore>,
    pending_audit_logs: RwLock<VecDeque<AuditLogEntry>>,
    sync_lock: Mutex<()>,
    target_patch_lock: Mutex<()>,
}

impl ServerWriteBehindStore {
    /// Creates a new `ServerWriteBehindStore` delegating to `inner`.
    #[must_use]
    pub fn new(inner: Arc<dyn WriteBehindStore>) -> Self {
        Self {
            inner,
            pending_audit_logs: RwLock::new(VecDeque::new()),
            sync_lock: Mutex::new(()),
            target_patch_lock: Mutex::new(()),
        }
    }

    /// Acquires the serialization lock protecting `PATCH /api/v1/targets/:id` PG+hot updates.
    pub async fn lock_target_patch(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.target_patch_lock.lock().await
    }

    /// Returns a snapshot of buffered, unflushed `AuditLogEntry` items in insertion order
    /// (oldest first, newest last).
    pub async fn get_pending_audit_logs(&self) -> Result<Vec<AuditLogEntry>, CoreError> {
        let guard = self.pending_audit_logs.read().await;
        Ok(guard.iter().cloned().collect())
    }

    async fn mirror_audit_logs(&self, logs: &[NewAuditLogEntry]) {
        if logs.is_empty() {
            return;
        }
        let mut guard = self.pending_audit_logs.write().await;
        for entry in logs {
            guard.push_back(AuditLogEntry {
                id: Uuid::new_v4(),
                event_type: entry.event_type.clone(),
                channel_type: entry.channel_type,
                vendor_slug: entry.vendor_slug.clone(),
                group_id: entry.group_id,
                target_id: entry.target_id,
                actor_sub: entry.actor_sub.clone(),
                recipient_summary: entry.recipient_summary.clone(),
                status: entry.status.clone(),
                message: entry.message.clone(),
                metadata: entry.metadata.clone(),
                created_at: Utc::now(),
            });
        }
        while guard.len() > PENDING_AUDIT_LOGS_MAX_LEN {
            let _ = guard.pop_front();
        }
    }
}

#[async_trait]
impl WriteBehindStore for ServerWriteBehindStore {
    async fn record_probe_write_behind(
        &self,
        group: &MonitorGroup,
        targets: &[MonitorTarget],
        stock_events: &[NewStockEvent],
        price_history: &[NewPriceHistoryEntry],
        audit_logs: &[NewAuditLogEntry],
    ) -> Result<(), CoreError> {
        let _sync_guard = self.sync_lock.lock().await;
        self.inner
            .record_probe_write_behind(group, targets, stock_events, price_history, audit_logs)
            .await?;
        self.mirror_audit_logs(audit_logs).await;
        Ok(())
    }

    async fn upsert_group_hot(&self, group: &MonitorGroup) -> Result<(), CoreError> {
        self.inner.upsert_group_hot(group).await
    }

    async fn upsert_target_hot(&self, target: &MonitorTarget) -> Result<(), CoreError> {
        self.inner.upsert_target_hot(target).await
    }

    async fn patch_target_user_fields_hot(
        &self,
        updated_from_pg: &MonitorTarget,
    ) -> Result<MonitorTarget, CoreError> {
        self.inner
            .patch_target_user_fields_hot(updated_from_pg)
            .await
    }

    async fn push_stock_events(&self, events: &[NewStockEvent]) -> Result<(), CoreError> {
        self.inner.push_stock_events(events).await
    }

    async fn push_price_history(&self, entries: &[NewPriceHistoryEntry]) -> Result<(), CoreError> {
        self.inner.push_price_history(entries).await
    }

    async fn push_audit_logs(&self, logs: &[NewAuditLogEntry]) -> Result<(), CoreError> {
        let _sync_guard = self.sync_lock.lock().await;
        self.inner.push_audit_logs(logs).await?;
        self.mirror_audit_logs(logs).await;
        Ok(())
    }

    async fn list_groups_hot(&self) -> Result<Vec<MonitorGroup>, CoreError> {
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
        let _sync_guard = self.sync_lock.lock().await;
        let batch = self.inner.pop_flush_batch().await?;
        let mut guard = self.pending_audit_logs.write().await;
        guard.clear();
        drop(guard);
        Ok(batch)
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
