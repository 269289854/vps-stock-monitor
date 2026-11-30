//! Encrypted SMTP notification settings & test delivery endpoints.

use std::sync::Arc;

use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use serde::Serialize;
use vsm_core::constants::DEFAULT_SMTP_IMPLICIT_TLS_PORT;
use vsm_core::crypto::{mask_secret, EnvelopeCipher};
use vsm_core::domain::{
    NewAuditLogEntry, NotificationChannelType, RenderedAlert, SmtpSettingsView, TestSmtpCmd,
    UpdateSmtpSettingsCmd,
};
use vsm_core::error::CoreError;
use vsm_core::notifiers::smtp::{SmtpChannelConfig, SmtpNotificationStrategy};

use crate::api::error::{ApiError, ApiJson, OptionalApiJson, RequestId};
use crate::auth::AuthenticatedAdmin;
use crate::config::resolve_smtp_tls_flags;
use crate::state::AppState;

/// Response payload returned by `POST /api/v1/settings/smtp/test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpTestResponse {
    pub ok: bool,
    pub recipients: Vec<String>,
    pub sent_at: DateTime<Utc>,
}

/// `GET /api/v1/settings/smtp` — returns masked SMTP settings (never raw password).
pub async fn get_smtp_settings(
    State(state): State<AppState>,
    AuthenticatedAdmin(_admin): AuthenticatedAdmin,
    req_id: RequestId,
) -> Result<Json<SmtpSettingsView>, ApiError> {
    let record_opt = state
        .repos
        .settings
        .get_notification_setting(NotificationChannelType::Smtp)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    let Some(record) = record_opt else {
        return Ok(Json(SmtpSettingsView {
            enabled: false,
            host: String::new(),
            port: DEFAULT_SMTP_IMPLICIT_TLS_PORT,
            username_hint: String::new(),
            has_password: false,
            from: String::new(),
            to: Vec::new(),
            use_starttls: false,
            use_tls: true,
            allow_insecure_plain: false,
            updated_at: None,
        }));
    };

    let cfg = decrypt_smtp_config(Arc::clone(&state.cipher), record.config_encrypted)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    Ok(Json(build_smtp_view(
        record.enabled,
        &cfg,
        Some(record.updated_at),
    )))
}

/// `PUT /api/v1/settings/smtp` — validates, applies 163 Mail defaults, encrypts with
/// AES-256-GCM on `spawn_blocking`, and stores SMTP settings.
pub async fn update_smtp_settings(
    State(state): State<AppState>,
    AuthenticatedAdmin(admin): AuthenticatedAdmin,
    req_id: RequestId,
    ApiJson(cmd): ApiJson<UpdateSmtpSettingsCmd>,
) -> Result<Json<SmtpSettingsView>, ApiError> {
    let host = cmd.host.trim().to_owned();
    let username = cmd.username.trim().to_owned();
    let to: Vec<String> = cmd
        .to
        .into_iter()
        .map(|addr| addr.trim().to_owned())
        .filter(|addr| !addr.is_empty())
        .collect();

    let requested_password = cmd
        .password
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(ToOwned::to_owned);

    let password = match requested_password {
        Some(pw) => pw,
        None => {
            if let Some(existing) = state
                .repos
                .settings
                .get_notification_setting(NotificationChannelType::Smtp)
                .await
                .map_err(|err| ApiError::new(&req_id.0, err))?
            {
                let decrypted =
                    decrypt_smtp_config(Arc::clone(&state.cipher), existing.config_encrypted)
                        .await
                        .map_err(|err| ApiError::new(&req_id.0, err))?;
                decrypted.password
            } else {
                String::new()
            }
        }
    };

    let from = cmd
        .from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(|| username.clone(), ToOwned::to_owned);

    let (use_tls, use_starttls) = resolve_smtp_tls_flags(cmd.port, cmd.use_tls, cmd.use_starttls);

    let channel_cfg = SmtpChannelConfig {
        host,
        port: cmd.port,
        username,
        password,
        from,
        to,
        use_starttls: Some(use_starttls),
        use_tls: Some(use_tls),
        allow_insecure_plain: cmd.allow_insecure_plain.unwrap_or(false),
    };

    SmtpNotificationStrategy::validate_config_with_allowlist(
        &channel_cfg,
        state.config.smtp_allow_localhost,
        &state.config.ssrf_allowlist_hosts,
    )
    .map_err(|err| ApiError::new(&req_id.0, err))?;

    let hint = format!(
        "{}:{} -> {}",
        channel_cfg.host,
        channel_cfg.port,
        channel_cfg.to.join(", ")
    );

    let cfg_for_encrypt = channel_cfg.clone();
    let cipher = Arc::clone(&state.cipher);
    let encrypted = tokio::task::spawn_blocking(move || -> Result<String, CoreError> {
        let json = serde_json::to_string(&cfg_for_encrypt)
            .map_err(|err| CoreError::Crypto(format!("failed to serialize SMTP config: {err}")))?;
        cipher.encrypt(&json)
    })
    .await
    .map_err(|err| {
        ApiError::new(
            &req_id.0,
            CoreError::Internal(format!("SMTP encryption task failed: {err}")),
        )
    })?
    .map_err(|err| ApiError::new(&req_id.0, err))?;

    let saved = state
        .repos
        .settings
        .upsert_notification_setting(
            NotificationChannelType::Smtp,
            cmd.enabled,
            &encrypted,
            &hint,
            Some(admin.id),
        )
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    Ok(Json(build_smtp_view(
        saved.enabled,
        &channel_cfg,
        Some(saved.updated_at),
    )))
}

/// `POST /api/v1/settings/smtp/test` — decrypts stored SMTP settings and dispatches a test email.
pub async fn test_smtp_settings(
    State(state): State<AppState>,
    AuthenticatedAdmin(admin): AuthenticatedAdmin,
    req_id: RequestId,
    OptionalApiJson(cmd): OptionalApiJson<TestSmtpCmd>,
) -> Result<Json<SmtpTestResponse>, ApiError> {
    let record = state
        .repos
        .settings
        .get_notification_setting(NotificationChannelType::Smtp)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?
        .ok_or_else(|| {
            ApiError::new(
                &req_id.0,
                CoreError::NotFound("SMTP settings are not configured yet".to_owned()),
            )
        })?;

    let mut cfg = decrypt_smtp_config(Arc::clone(&state.cipher), record.config_encrypted)
        .await
        .map_err(|err| ApiError::new(&req_id.0, err))?;

    if let Some(ref override_to) = cmd.to {
        let trimmed = override_to.trim();
        if !trimmed.is_empty() {
            cfg.to = vec![trimmed.to_owned()];
        }
    }

    let (use_tls, use_starttls) = resolve_smtp_tls_flags(cfg.port, cfg.use_tls, cfg.use_starttls);
    cfg.use_tls = Some(use_tls);
    cfg.use_starttls = Some(use_starttls);
    if cfg.from.trim().is_empty() {
        cfg.from = cfg.username.trim().to_owned();
    }

    SmtpNotificationStrategy::validate_config_with_allowlist(
        &cfg,
        state.config.smtp_allow_localhost,
        &state.config.ssrf_allowlist_hosts,
    )
    .map_err(|err| ApiError::new(&req_id.0, err))?;

    let cfg_json = serde_json::to_value(&cfg).map_err(|err| {
        ApiError::new(
            &req_id.0,
            CoreError::Internal(format!("failed to serialize SMTP config: {err}")),
        )
    })?;

    let now = Utc::now();
    let alert = RenderedAlert {
        subject: "[vps-stock-monitor] SMTP Test Notification".to_owned(),
        text_body: format!(
            "SMTP delivery test succeeded for vps-stock-monitor.\nTriggered by: {}\nTimestamp: {}",
            admin.oidc_sub,
            now.to_rfc3339()
        ),
        html_body: format!(
            "<p>SMTP delivery test succeeded for <strong>vps-stock-monitor</strong>.</p><p>Triggered by: {}<br/>Timestamp: {}</p>",
            admin.oidc_sub,
            now.to_rfc3339()
        ),
    };

    let recipients_summary = cfg.to.join(", ");
    let send_result = state
        .notifiers
        .send(NotificationChannelType::Smtp, &cfg_json, &alert)
        .await;

    let (status, message) = match &send_result {
        Ok(()) => (
            "sent".to_owned(),
            Some("SMTP test email delivered".to_owned()),
        ),
        Err(err) => ("failed".to_owned(), Some(err.to_string())),
    };

    let _ = state
        .repos
        .audit_logs
        .append_audit_log(NewAuditLogEntry {
            event_type: "smtp_test".to_owned(),
            channel_type: Some(NotificationChannelType::Smtp),
            vendor_slug: None,
            group_id: None,
            target_id: None,
            actor_sub: Some(admin.oidc_sub),
            recipient_summary: Some(recipients_summary),
            status,
            message,
            metadata: serde_json::json!({
                "host": cfg.host,
                "port": cfg.port,
            }),
        })
        .await;

    send_result.map_err(|err| ApiError::new(&req_id.0, err))?;

    Ok(Json(SmtpTestResponse {
        ok: true,
        recipients: cfg.to,
        sent_at: Utc::now(),
    }))
}

async fn decrypt_smtp_config(
    cipher: Arc<EnvelopeCipher>,
    encrypted: String,
) -> Result<SmtpChannelConfig, CoreError> {
    tokio::task::spawn_blocking(move || -> Result<SmtpChannelConfig, CoreError> {
        let plaintext = cipher.decrypt(&encrypted)?;
        let value: serde_json::Value = serde_json::from_str(&plaintext).map_err(|err| {
            CoreError::Crypto(format!("invalid decrypted SMTP config JSON: {err}"))
        })?;
        SmtpNotificationStrategy::parse_config(&value)
    })
    .await
    .map_err(|err| CoreError::Internal(format!("SMTP decryption task failed: {err}")))?
}

fn build_smtp_view(
    enabled: bool,
    cfg: &SmtpChannelConfig,
    updated_at: Option<DateTime<Utc>>,
) -> SmtpSettingsView {
    let (use_tls, use_starttls) = resolve_smtp_tls_flags(cfg.port, cfg.use_tls, cfg.use_starttls);
    SmtpSettingsView {
        enabled,
        host: cfg.host.clone(),
        port: cfg.port,
        username_hint: mask_secret(&cfg.username),
        has_password: !cfg.password.trim().is_empty(),
        from: cfg.effective_from().to_owned(),
        to: cfg.to.clone(),
        use_starttls,
        use_tls,
        allow_insecure_plain: cfg.allow_insecure_plain,
        updated_at,
    }
}
