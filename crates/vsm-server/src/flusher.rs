//! Periodic and manual Redis DB 5 Write-Behind -> PostgreSQL batch flusher
//! with single-transaction `UNNEST` persistence and Fire-and-Drop failure semantics.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use tokio::sync::Mutex;
use vsm_core::error::CoreError;
use vsm_core::{FlushStatusRecord, WriteBehindBatch, WriteBehindStore};

use crate::repo::pg::{PgFlushOutcome, PgRepositoryStore};

/// Persistence sink invoked by [`PgWriteBehindFlusher`] to flush a popped batch.
#[async_trait]
pub trait BatchFlushSink: Send + Sync {
    async fn flush_batch(&self, batch: &WriteBehindBatch) -> Result<PgFlushOutcome, CoreError>;
}

#[async_trait]
impl BatchFlushSink for PgRepositoryStore {
    async fn flush_batch(&self, batch: &WriteBehindBatch) -> Result<PgFlushOutcome, CoreError> {
        self.flush_write_behind_batch(
            &batch.groups,
            &batch.targets,
            &batch.stock_events,
            &batch.price_history,
            &batch.audit_logs,
        )
        .await
    }
}

/// Coordinates atomic batch popping from `WriteBehindStore` and single-transaction
/// PostgreSQL flushing (`PG_FLUSH_INTERVAL_SECS=600` or manual `flush-now`).
pub struct PgWriteBehindFlusher {
    write_behind: Arc<dyn WriteBehindStore>,
    sink: Option<Arc<dyn BatchFlushSink>>,
    flush_lock: Mutex<()>,
}

impl PgWriteBehindFlusher {
    /// Constructs a new `PgWriteBehindFlusher`.
    #[must_use]
    pub fn new(
        write_behind: Arc<dyn WriteBehindStore>,
        sink: Option<Arc<dyn BatchFlushSink>>,
    ) -> Self {
        Self {
            write_behind,
            sink,
            flush_lock: Mutex::new(()),
        }
    }

    /// Atomically pops pending dirty groups/targets and buffered queues, then flushes
    /// them to PostgreSQL in a single transaction.
    ///
    /// - Empty batch: executes **0 PostgreSQL queries** and returns immediately.
    /// - PG transaction failure: logs `tracing::warn!`, updates `vsm:v1:wb:flush:last`
    ///   with failed status, and **discards the popped batch** (fire-and-drop; never re-queues).
    pub async fn flush_now(&self) -> Result<FlushStatusRecord, CoreError> {
        let _guard = self.flush_lock.lock().await;
        let batch = self.write_behind.pop_flush_batch().await?;

        if batch.is_empty() {
            return Ok(FlushStatusRecord {
                last_flush_at: Some(Utc::now()),
                last_flush_status: "empty".to_owned(),
                groups_flushed: 0,
                targets_flushed: 0,
                events_flushed: 0,
                price_history_flushed: 0,
                audit_logs_flushed: 0,
                error_message: None,
            });
        }

        let now = Utc::now();
        let status = match &self.sink {
            Some(sink) => match sink.flush_batch(&batch).await {
                Ok(outcome) => FlushStatusRecord {
                    last_flush_at: Some(now),
                    last_flush_status: "ok".to_owned(),
                    groups_flushed: outcome.groups_flushed,
                    targets_flushed: outcome.targets_flushed,
                    events_flushed: outcome.stock_events_flushed,
                    price_history_flushed: outcome.price_history_flushed,
                    audit_logs_flushed: outcome.audit_logs_flushed,
                    error_message: None,
                },
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        groups = batch.groups.len(),
                        targets = batch.targets.len(),
                        stock_events = batch.stock_events.len(),
                        price_history = batch.price_history.len(),
                        audit_logs = batch.audit_logs.len(),
                        "PostgreSQL write-behind flush failed; discarding popped batch (fire-and-drop)"
                    );
                    FlushStatusRecord {
                        last_flush_at: Some(now),
                        last_flush_status: "failed".to_owned(),
                        groups_flushed: 0,
                        targets_flushed: 0,
                        events_flushed: 0,
                        price_history_flushed: 0,
                        audit_logs_flushed: 0,
                        error_message: Some(err.to_string()),
                    }
                }
            },
            None => FlushStatusRecord {
                last_flush_at: Some(now),
                last_flush_status: "skipped_no_db".to_owned(),
                groups_flushed: 0,
                targets_flushed: 0,
                events_flushed: 0,
                price_history_flushed: 0,
                audit_logs_flushed: 0,
                error_message: None,
            },
        };

        if let Err(err) = self.write_behind.set_flush_status(&status).await {
            tracing::warn!(error = %err, "failed to record flush status metadata");
        }

        Ok(status)
    }
}
