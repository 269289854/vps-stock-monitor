//! Audit log / alert history endpoints (`GET /api/v1/alerts`).

use std::collections::HashSet;

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;
use vsm_core::domain::{AuditLogEntry, NotificationChannelType};

use crate::api::error::{ApiError, ApiQuery, RequestId};
use crate::auth::AuthenticatedAdmin;
use crate::state::AppState;

const DEFAULT_ALERTS_LIMIT: usize = 100;
const MAX_ALERTS_LIMIT: usize = 500;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertsQuery {
    pub limit: Option<usize>,
}

#[derive(Hash, PartialEq, Eq)]
struct AuditDedupKey {
    created_at: DateTime<Utc>,
    event_type: String,
    channel_type: Option<NotificationChannelType>,
    vendor_slug: Option<String>,
    group_id: Option<Uuid>,
    target_id: Option<Uuid>,
    actor_sub: Option<String>,
    recipient_summary: Option<String>,
    status: String,
    message: Option<String>,
    metadata_json: String,
}

impl AuditDedupKey {
    fn from_entry(entry: &AuditLogEntry) -> Self {
        Self {
            created_at: entry.created_at,
            event_type: entry.event_type.clone(),
            channel_type: entry.channel_type,
            vendor_slug: entry.vendor_slug.clone(),
            group_id: entry.group_id,
            target_id: entry.target_id,
            actor_sub: entry.actor_sub.clone(),
            recipient_summary: entry.recipient_summary.clone(),
            status: entry.status.clone(),
            message: entry.message.clone(),
            metadata_json: entry.metadata.to_string(),
        }
    }
}

struct RankedAuditLog {
    entry: AuditLogEntry,
    pending_rank: usize,
}

/// `GET /api/v1/alerts` — lists recent alert dispatch & system audit logs,
/// merging flushed PostgreSQL rows with buffered `WriteBehindStore` entries.
pub async fn list_alerts(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
    ApiQuery(query): ApiQuery<AlertsQuery>,
) -> Result<Json<Vec<AuditLogEntry>>, ApiError> {
    let limit = match query.limit {
        Some(v) if v == 0 || v > MAX_ALERTS_LIMIT => {
            return Err(ApiError::invalid_input(
                &req_id.0,
                format!("limit must be between 1 and {MAX_ALERTS_LIMIT}"),
            ));
        }
        Some(v) => v,
        None => DEFAULT_ALERTS_LIMIT,
    };

    let (pg_logs, pending_logs) = tokio::try_join!(
        state.repos.audit_logs.list_audit_logs(limit),
        state.server_write_behind.get_pending_audit_logs(),
    )
    .map_err(|err| ApiError::new(&req_id.0, err))?;

    Ok(Json(merge_audit_logs(pg_logs, pending_logs, limit)))
}

fn merge_audit_logs(
    pg_logs: Vec<AuditLogEntry>,
    pending_logs: Vec<AuditLogEntry>,
    limit: usize,
) -> Vec<AuditLogEntry> {
    let mut seen_ids: HashSet<Uuid> = HashSet::with_capacity(pg_logs.len() + pending_logs.len());
    let mut seen_keys: HashSet<AuditDedupKey> =
        HashSet::with_capacity(pg_logs.len() + pending_logs.len());
    let mut merged: Vec<RankedAuditLog> = Vec::with_capacity(pg_logs.len() + pending_logs.len());

    for entry in pg_logs {
        let key = AuditDedupKey::from_entry(&entry);
        let id_new = seen_ids.insert(entry.id);
        let key_new = seen_keys.insert(key);
        if id_new && key_new {
            merged.push(RankedAuditLog {
                entry,
                pending_rank: 0,
            });
        }
    }

    for (idx, entry) in pending_logs.into_iter().enumerate() {
        let key = AuditDedupKey::from_entry(&entry);
        let id_new = seen_ids.insert(entry.id);
        let key_new = seen_keys.insert(key);
        if id_new && key_new {
            merged.push(RankedAuditLog {
                entry,
                pending_rank: idx + 1,
            });
        }
    }

    merged.sort_by(|a, b| {
        b.entry
            .created_at
            .cmp(&a.entry.created_at)
            .then(b.pending_rank.cmp(&a.pending_rank))
    });
    merged.truncate(limit);
    merged.into_iter().map(|item| item.entry).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_log(id: Uuid, event_type: &str, created_at: DateTime<Utc>) -> AuditLogEntry {
        AuditLogEntry {
            id,
            event_type: event_type.to_owned(),
            channel_type: None,
            vendor_slug: Some("cstserver".to_owned()),
            group_id: None,
            target_id: None,
            actor_sub: None,
            recipient_summary: None,
            status: "recorded".to_owned(),
            message: None,
            metadata: serde_json::json!({}),
            created_at,
        }
    }

    #[test]
    fn merge_audit_logs_orders_newest_pending_first_and_deduplicates() {
        let ts = Utc::now();
        let pg_id = Uuid::new_v4();
        let pg_row = mk_log(pg_id, "pg_row", ts);
        let pending_older = mk_log(Uuid::new_v4(), "pending_older", ts);
        let pending_newer = mk_log(Uuid::new_v4(), "pending_newer", ts);
        let dup_pg = mk_log(pg_id, "pg_row", ts);

        let merged = merge_audit_logs(vec![pg_row], vec![pending_older, dup_pg, pending_newer], 10);
        let types: Vec<&str> = merged.iter().map(|e| e.event_type.as_str()).collect();
        assert_eq!(types, vec!["pending_newer", "pending_older", "pg_row"]);
    }
}
