//! Domain event bus (`tokio::sync::broadcast`) and observer implementations.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch};
use uuid::Uuid;

use crate::constants::{
    DEFAULT_PRICE_COOLDOWN_SECS, DEFAULT_RESTOCK_COOLDOWN_SECS, FAULT_ALERT_CONSECUTIVE_FAILURES,
    SECRET_MASK_REDACTED_PLACEHOLDER,
};
use crate::crypto::{mask_secret, EnvelopeCipher};
use crate::domain::{
    MonitorEventKind, MonitorTarget, NewAuditLogEntry, NotificationChannelType,
    NotificationSettingsRecord, StockStatus, TargetFilterQuery,
};
use crate::error::CoreError;
use crate::notifiers::{render_alert, AlertContext, NotifierRegistry};
use crate::traits::{
    AuditLogRepository, GroupCache, PromoRepository, SettingsRepository, TargetRepository,
    WriteBehindStore,
};

/// Typed payload for `MonitorEventKind::StockChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockChangedPayload {
    pub target_id: Uuid,
    pub target_name: String,
    pub from_status: StockStatus,
    pub to_status: StockStatus,
    pub should_alert: bool,
    pub cooldown_secs: i32,
}

/// Typed payload for `MonitorEventKind::PriceChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceChangedPayload {
    pub target_id: Uuid,
    pub target_name: String,
    pub previous_cents: Option<i64>,
    pub current_cents: i64,
    pub price_currency: String,
    pub billing_cycle: String,
    pub price_display: String,
    pub should_alert: bool,
    pub cooldown_secs: i32,
}

/// Typed payload for `MonitorEventKind::ProbeFailed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeFailedPayload {
    pub external_gid: String,
    pub group_name: String,
    pub consecutive_failures: i32,
    pub error: String,
    pub should_alert: bool,
    pub cooldown_secs: i32,
}

/// Typed payload for `MonitorEventKind::ProbeRecovered`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeRecoveredPayload {
    pub external_gid: String,
    pub consecutive_failures_before: i32,
}

/// Typed payload for `MonitorEventKind::GroupSynced`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupSyncedPayload {
    pub external_gid: String,
    pub parsed_count: usize,
    pub transitions: usize,
}

/// Typed payload for `MonitorEventKind::Heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeartbeatPayload {
    pub external_gid: String,
    pub sha256_hex: String,
}

/// Domain event broadcast to SSE, alert dispatch, and audit observers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorEvent {
    pub kind: MonitorEventKind,
    pub vendor_slug: String,
    pub group_id: Option<Uuid>,
    pub target_id: Option<Uuid>,
    pub payload: serde_json::Value,
    pub occurred_at: DateTime<Utc>,
}

impl MonitorEvent {
    /// Constructs a `StockChanged` domain event.
    #[must_use]
    pub fn stock_changed(
        vendor_slug: impl Into<String>,
        group_id: Uuid,
        payload: &StockChangedPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::StockChanged,
            vendor_slug: vendor_slug.into(),
            group_id: Some(group_id),
            target_id: Some(payload.target_id),
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }

    /// Constructs a `PriceChanged` domain event.
    #[must_use]
    pub fn price_changed(
        vendor_slug: impl Into<String>,
        group_id: Uuid,
        payload: &PriceChangedPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::PriceChanged,
            vendor_slug: vendor_slug.into(),
            group_id: Some(group_id),
            target_id: Some(payload.target_id),
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }

    /// Constructs a `ProbeFailed` domain event.
    #[must_use]
    pub fn probe_failed(
        vendor_slug: impl Into<String>,
        group_id: Uuid,
        target_id: Option<Uuid>,
        payload: &ProbeFailedPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::ProbeFailed,
            vendor_slug: vendor_slug.into(),
            group_id: Some(group_id),
            target_id,
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }

    /// Constructs a `ProbeRecovered` domain event.
    #[must_use]
    pub fn probe_recovered(
        vendor_slug: impl Into<String>,
        group_id: Uuid,
        target_id: Option<Uuid>,
        payload: &ProbeRecoveredPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::ProbeRecovered,
            vendor_slug: vendor_slug.into(),
            group_id: Some(group_id),
            target_id,
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }

    /// Constructs a `GroupSynced` domain event.
    #[must_use]
    pub fn group_synced(
        vendor_slug: impl Into<String>,
        group_id: Uuid,
        payload: &GroupSyncedPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::GroupSynced,
            vendor_slug: vendor_slug.into(),
            group_id: Some(group_id),
            target_id: None,
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }

    /// Constructs a `Heartbeat` domain event.
    #[must_use]
    pub fn heartbeat(
        vendor_slug: impl Into<String>,
        group_id: Option<Uuid>,
        payload: &HeartbeatPayload,
        occurred_at: DateTime<Utc>,
    ) -> Self {
        Self {
            kind: MonitorEventKind::Heartbeat,
            vendor_slug: vendor_slug.into(),
            group_id,
            target_id: None,
            payload: serde_json::to_value(payload).unwrap_or(serde_json::Value::Null),
            occurred_at,
        }
    }
}

/// Broadcast-backed event bus decoupling pipeline state updates from observers.
#[derive(Clone)]
pub struct MonitorEventBus {
    sender: broadcast::Sender<MonitorEvent>,
}

impl MonitorEventBus {
    /// Creates a new `MonitorEventBus` with the given ring-buffer capacity.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let (sender, _) = broadcast::channel(capacity.max(16));
        Self { sender }
    }

    /// Publishes an event, returning the active subscriber count (0 if none).
    #[must_use]
    pub fn publish(&self, event: MonitorEvent) -> usize {
        self.sender.send(event).unwrap_or(0)
    }

    /// Subscribes to live `MonitorEvent` notifications.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<MonitorEvent> {
        self.sender.subscribe()
    }
}

impl Default for MonitorEventBus {
    fn default() -> Self {
        Self::new(256)
    }
}

/// Asynchronous observer consuming `MonitorEvent`s from `MonitorEventBus`.
#[async_trait]
pub trait MonitorObserver: Send + Sync {
    fn name(&self) -> &'static str;
    async fn on_event(&self, event: &MonitorEvent) -> Result<(), CoreError>;
}

/// Drives an observer over a `broadcast::Receiver` with graceful shutdown and
/// lag resilience (`RecvError::Lagged` logs a warning and continues).
pub async fn run_observer_loop<O: MonitorObserver>(
    observer: Arc<O>,
    mut rx: broadcast::Receiver<MonitorEvent>,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        if *shutdown.borrow() {
            break;
        }
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            recv = rx.recv() => {
                match recv {
                    Ok(event) => {
                        if let Err(err) = observer.on_event(&event).await {
                            tracing::warn!(
                                observer = observer.name(),
                                kind = %event.kind,
                                error = %err,
                                "observer failed to handle MonitorEvent"
                            );
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            observer = observer.name(),
                            skipped,
                            "observer lagged behind MonitorEventBus; continuing"
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

/// Observer responsible for acquiring distributed cooldowns, decrypting SMTP settings,
/// rendering alerts with 3-tier active promo codes, dispatching via `NotifierRegistry`,
/// and writing delivery audit logs.
pub struct AlertDispatchObserver {
    cache: Arc<dyn GroupCache>,
    targets: Arc<dyn TargetRepository>,
    promos: Arc<dyn PromoRepository>,
    settings: Arc<dyn SettingsRepository>,
    audit_logs: Arc<dyn AuditLogRepository>,
    notifiers: Arc<NotifierRegistry>,
    cipher: Arc<EnvelopeCipher>,
    write_behind: Option<Arc<dyn WriteBehindStore>>,
    fault_alert_threshold: i32,
}

impl AlertDispatchObserver {
    #[must_use]
    pub fn new(
        cache: Arc<dyn GroupCache>,
        targets: Arc<dyn TargetRepository>,
        promos: Arc<dyn PromoRepository>,
        settings: Arc<dyn SettingsRepository>,
        audit_logs: Arc<dyn AuditLogRepository>,
        notifiers: Arc<NotifierRegistry>,
        cipher: Arc<EnvelopeCipher>,
    ) -> Self {
        Self {
            cache,
            targets,
            promos,
            settings,
            audit_logs,
            notifiers,
            cipher,
            write_behind: None,
            fault_alert_threshold: FAULT_ALERT_CONSECUTIVE_FAILURES,
        }
    }

    /// Attaches an optional `WriteBehindStore` so delivery audit entries buffer in Redis DB 5.
    #[must_use]
    pub fn with_write_behind(mut self, write_behind: Arc<dyn WriteBehindStore>) -> Self {
        self.write_behind = Some(write_behind);
        self
    }

    /// Configures the minimum consecutive probe failures before dispatching a fault alert.
    #[must_use]
    pub const fn with_fault_alert_threshold(mut self, threshold: i32) -> Self {
        self.fault_alert_threshold = if threshold < 1 { 1 } else { threshold };
        self
    }

    /// Processes a single event; returns `Ok(true)` if an alert was dispatched,
    /// `Ok(false)` if skipped (not alert-worthy, in cooldown, or channel disabled).
    pub async fn handle_event(&self, event: &MonitorEvent) -> Result<bool, CoreError> {
        match event.kind {
            MonitorEventKind::StockChanged => self.handle_stock_changed(event).await,
            MonitorEventKind::PriceChanged => self.handle_price_changed(event).await,
            MonitorEventKind::ProbeFailed => self.handle_probe_failed(event).await,
            MonitorEventKind::ProbeRecovered => {
                if let Some(group_id) = event.group_id {
                    let key = format!("cooldown:fault:{group_id}");
                    let _ = self.cache.clear_cooldown(&key).await;
                }
                Ok(false)
            }
            MonitorEventKind::GroupSynced | MonitorEventKind::Heartbeat => Ok(false),
        }
    }

    async fn resolve_target(&self, target_id: Uuid) -> Result<Option<MonitorTarget>, CoreError> {
        if let Some(wb) = &self.write_behind {
            if let Some(target) = wb
                .list_targets_hot(&TargetFilterQuery::default())
                .await?
                .into_iter()
                .find(|t| t.id == target_id)
            {
                return Ok(Some(target));
            }
        }
        self.targets.get_target_by_id(target_id).await
    }

    async fn load_enabled_smtp_setting(
        &self,
    ) -> Result<Option<NotificationSettingsRecord>, CoreError> {
        let Some(setting) = self
            .settings
            .get_notification_setting(NotificationChannelType::Smtp)
            .await?
        else {
            return Ok(None);
        };
        if !setting.enabled {
            return Ok(None);
        }
        Ok(Some(setting))
    }

    async fn handle_stock_changed(&self, event: &MonitorEvent) -> Result<bool, CoreError> {
        let payload: StockChangedPayload =
            serde_json::from_value(event.payload.clone()).map_err(|err| {
                CoreError::InvalidInput(format!("invalid StockChangedPayload: {err}"))
            })?;
        if !payload.should_alert || payload.to_status != StockStatus::InStock {
            return Ok(false);
        }

        let Some(target) = self.resolve_target(payload.target_id).await? else {
            return Ok(false);
        };
        let Some(setting) = self.load_enabled_smtp_setting().await? else {
            return Ok(false);
        };

        let cooldown_secs = u64::try_from(payload.cooldown_secs.max(0))
            .unwrap_or(u64::try_from(DEFAULT_RESTOCK_COOLDOWN_SECS).unwrap_or(1800));
        if cooldown_secs > 0 {
            let key = format!("cooldown:restock:{}", payload.target_id);
            if !self
                .cache
                .try_acquire_cooldown(&key, Duration::from_secs(cooldown_secs))
                .await?
            {
                return Ok(false);
            }
        }

        let promos = self
            .promos
            .list_active_promos_for_target(
                &target.vendor_slug,
                target.group_id,
                target.id,
                Utc::now(),
            )
            .await?;

        let rendered = render_alert(&AlertContext::Restock {
            target: &target,
            promos: &promos,
        });

        self.dispatch_smtp_and_audit(
            "alert_restock",
            Some(target.vendor_slug.clone()),
            Some(target.group_id),
            Some(target.id),
            &setting,
            &rendered,
        )
        .await
    }

    async fn handle_price_changed(&self, event: &MonitorEvent) -> Result<bool, CoreError> {
        let payload: PriceChangedPayload =
            serde_json::from_value(event.payload.clone()).map_err(|err| {
                CoreError::InvalidInput(format!("invalid PriceChangedPayload: {err}"))
            })?;
        if !payload.should_alert {
            return Ok(false);
        }
        let Some(previous_cents) = payload.previous_cents else {
            return Ok(false);
        };

        let Some(target) = self.resolve_target(payload.target_id).await? else {
            return Ok(false);
        };
        let Some(setting) = self.load_enabled_smtp_setting().await? else {
            return Ok(false);
        };

        let cooldown_secs = u64::try_from(payload.cooldown_secs.max(0))
            .unwrap_or(u64::try_from(DEFAULT_PRICE_COOLDOWN_SECS).unwrap_or(1800));
        if cooldown_secs > 0 {
            let key = format!("cooldown:price:{}", payload.target_id);
            if !self
                .cache
                .try_acquire_cooldown(&key, Duration::from_secs(cooldown_secs))
                .await?
            {
                return Ok(false);
            }
        }

        let promos = self
            .promos
            .list_active_promos_for_target(
                &target.vendor_slug,
                target.group_id,
                target.id,
                Utc::now(),
            )
            .await?;

        let rendered = render_alert(&AlertContext::PriceDrop {
            target: &target,
            previous_cents,
            current_cents: payload.current_cents,
            promos: &promos,
        });

        self.dispatch_smtp_and_audit(
            "alert_price_drop",
            Some(target.vendor_slug.clone()),
            Some(target.group_id),
            Some(target.id),
            &setting,
            &rendered,
        )
        .await
    }

    async fn handle_probe_failed(&self, event: &MonitorEvent) -> Result<bool, CoreError> {
        let payload: ProbeFailedPayload = serde_json::from_value(event.payload.clone())
            .map_err(|err| CoreError::InvalidInput(format!("invalid ProbeFailedPayload: {err}")))?;
        if !payload.should_alert || payload.consecutive_failures < self.fault_alert_threshold.max(1)
        {
            return Ok(false);
        }

        let Some(setting) = self.load_enabled_smtp_setting().await? else {
            return Ok(false);
        };

        let scope_id = event.group_id.or(event.target_id).unwrap_or_else(Uuid::nil);
        let cooldown_secs = u64::try_from(payload.cooldown_secs.max(0)).unwrap_or(1800);
        if cooldown_secs > 0 {
            let key = format!("cooldown:fault:{scope_id}");
            if !self
                .cache
                .try_acquire_cooldown(&key, Duration::from_secs(cooldown_secs))
                .await?
            {
                return Ok(false);
            }
        }

        let rendered = render_alert(&AlertContext::Fault {
            vendor_slug: &event.vendor_slug,
            group_name: &payload.group_name,
            external_gid: &payload.external_gid,
            consecutive_failures: payload.consecutive_failures,
            error_summary: &payload.error,
        });

        self.dispatch_smtp_and_audit(
            "alert_fault",
            Some(event.vendor_slug.clone()),
            event.group_id,
            event.target_id,
            &setting,
            &rendered,
        )
        .await
    }

    async fn dispatch_smtp_and_audit(
        &self,
        event_type: &str,
        vendor_slug: Option<String>,
        group_id: Option<Uuid>,
        target_id: Option<Uuid>,
        setting: &NotificationSettingsRecord,
        rendered: &crate::domain::RenderedAlert,
    ) -> Result<bool, CoreError> {
        let decrypted_json = self.cipher.decrypt(&setting.config_encrypted)?;
        let config_json: serde_json::Value =
            serde_json::from_str(&decrypted_json).map_err(|err| {
                CoreError::InvalidConfig(format!("invalid decrypted SMTP settings JSON: {err}"))
            })?;

        let recipient_summary = summarize_recipients(&config_json);
        let send_result = self
            .notifiers
            .send(NotificationChannelType::Smtp, &config_json, rendered)
            .await;

        let (status, message) = match &send_result {
            Ok(()) => ("sent".to_owned(), Some(rendered.subject.clone())),
            Err(err) => ("failed".to_owned(), Some(err.to_string())),
        };

        let entry = NewAuditLogEntry {
            event_type: event_type.to_owned(),
            channel_type: Some(NotificationChannelType::Smtp),
            vendor_slug,
            group_id,
            target_id,
            actor_sub: None,
            recipient_summary: Some(recipient_summary),
            status,
            message,
            metadata: serde_json::json!({ "subject": rendered.subject }),
        };

        if let Some(wb) = &self.write_behind {
            let _ = wb.push_audit_logs(&[entry]).await;
        } else {
            let _ = self.audit_logs.append_audit_log(entry).await;
        }

        send_result.map(|()| true)
    }
}

fn summarize_recipients(config_json: &serde_json::Value) -> String {
    let masked: Vec<String> = config_json
        .get("to")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str())
                .map(mask_secret)
                .filter(|m| !m.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if masked.is_empty() {
        SECRET_MASK_REDACTED_PLACEHOLDER.to_owned()
    } else {
        masked.join(", ")
    }
}

#[async_trait]
impl MonitorObserver for AlertDispatchObserver {
    fn name(&self) -> &'static str {
        "AlertDispatchObserver"
    }

    async fn on_event(&self, event: &MonitorEvent) -> Result<(), CoreError> {
        let _ = self.handle_event(event).await?;
        Ok(())
    }
}

/// Formatted Server-Sent Event frame emitted by `SsePushObserver`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: &'static str,
    pub data: String,
}

/// Formatter / observer translating `MonitorEvent` into SSE wire frames.
#[derive(Debug, Default, Clone, Copy)]
pub struct SsePushObserver;

impl SsePushObserver {
    /// Serializes a `MonitorEvent` into an SSE event name + JSON payload frame.
    pub fn format_event(event: &MonitorEvent) -> Result<SseFrame, CoreError> {
        let data = serde_json::to_string(event).map_err(|err| {
            CoreError::Internal(format!("failed to serialize SSE MonitorEvent: {err}"))
        })?;
        Ok(SseFrame {
            event: event.kind.as_str(),
            data,
        })
    }
}

/// Observer recording non-heartbeat domain events into `WriteBehindStore` or `AuditLogRepository`.
pub struct AuditObserver {
    audit_logs: Arc<dyn AuditLogRepository>,
    write_behind: Option<Arc<dyn WriteBehindStore>>,
}

impl AuditObserver {
    #[must_use]
    pub fn new(audit_logs: Arc<dyn AuditLogRepository>) -> Self {
        Self {
            audit_logs,
            write_behind: None,
        }
    }

    /// Attaches an optional `WriteBehindStore` so audit logs buffer in Redis DB 5.
    #[must_use]
    pub fn with_write_behind(mut self, write_behind: Arc<dyn WriteBehindStore>) -> Self {
        self.write_behind = Some(write_behind);
        self
    }
}

#[async_trait]
impl MonitorObserver for AuditObserver {
    fn name(&self) -> &'static str {
        "AuditObserver"
    }

    async fn on_event(&self, event: &MonitorEvent) -> Result<(), CoreError> {
        if event.kind == MonitorEventKind::Heartbeat {
            return Ok(());
        }
        let entry = NewAuditLogEntry {
            event_type: format!("event_{}", event.kind.as_str()),
            channel_type: None,
            vendor_slug: Some(event.vendor_slug.clone()),
            group_id: event.group_id,
            target_id: event.target_id,
            actor_sub: None,
            recipient_summary: None,
            status: "recorded".to_owned(),
            message: None,
            metadata: event.payload.clone(),
        };
        if let Some(wb) = &self.write_behind {
            wb.push_audit_logs(&[entry]).await?;
        } else {
            self.audit_logs.append_audit_log(entry).await?;
        }
        Ok(())
    }
}
