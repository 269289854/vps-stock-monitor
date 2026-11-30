//! Lettre SMTP notification strategy (`tokio1-rustls-tls`) supporting
//! implicit TLS (port 465), STARTTLS (port 587), and 163 Mail `from` fallback.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use lettre::message::{Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::constants::{
    DEFAULT_SMTP_IMPLICIT_TLS_PORT, DEFAULT_SMTP_PORT, DEFAULT_SMTP_TIMEOUT_SECS,
    SECRET_MASK_REDACTED_PLACEHOLDER,
};
use crate::domain::{NotificationChannelType, RenderedAlert};
use crate::error::CoreError;
use crate::traits::NotificationStrategy;

/// Encrypted SMTP channel configuration payload.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpChannelConfig {
    pub host: String,
    #[serde(default = "default_smtp_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub from: String,
    #[serde(
        default,
        alias = "recipients",
        deserialize_with = "deserialize_recipients"
    )]
    pub to: Vec<String>,
    #[serde(default, alias = "use_starttls")]
    pub use_starttls: Option<bool>,
    #[serde(default, alias = "use_tls")]
    pub use_tls: Option<bool>,
    #[serde(default, alias = "allow_insecure_plain")]
    pub allow_insecure_plain: bool,
}

const fn default_smtp_port() -> u16 {
    DEFAULT_SMTP_PORT
}

fn deserialize_recipients<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<String>),
        One(String),
    }

    match OneOrMany::deserialize(deserializer)? {
        OneOrMany::Many(items) => Ok(items
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()),
        OneOrMany::One(raw) => Ok(raw
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect()),
    }
}

impl SmtpChannelConfig {
    /// Resolves the effective `MAIL FROM` sender address, falling back to `username`
    /// when `from` is empty (required by providers such as 163 Mail).
    #[must_use]
    pub fn effective_from(&self) -> &str {
        let trimmed = self.from.trim();
        if trimmed.is_empty() {
            self.username.trim()
        } else {
            trimmed
        }
    }

    /// Resolves the TLS transport mode (`Plain`, `ImplicitTls`, or `StartTls`).
    #[must_use]
    pub fn tls_mode(&self) -> SmtpTlsMode {
        if self.allow_insecure_plain {
            SmtpTlsMode::Plain
        } else if self.use_tls == Some(true)
            || (self.use_tls.is_none()
                && self.use_starttls != Some(true)
                && self.port == DEFAULT_SMTP_IMPLICIT_TLS_PORT)
        {
            SmtpTlsMode::ImplicitTls
        } else {
            SmtpTlsMode::StartTls
        }
    }
}

/// Transport encryption mode selected for SMTP delivery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTlsMode {
    Plain,
    ImplicitTls,
    StartTls,
}

impl fmt::Debug for SmtpChannelConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_username = if self.username.trim().is_empty() {
            ""
        } else {
            SECRET_MASK_REDACTED_PLACEHOLDER
        };
        let redacted_password = if self.password.is_empty() {
            ""
        } else {
            SECRET_MASK_REDACTED_PLACEHOLDER
        };
        f.debug_struct("SmtpChannelConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &redacted_username)
            .field("password", &redacted_password)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("use_starttls", &self.use_starttls)
            .field("use_tls", &self.use_tls)
            .field("allow_insecure_plain", &self.allow_insecure_plain)
            .finish()
    }
}

/// Async DNS resolution abstraction used for SSRF validation before SMTP delivery.
#[async_trait]
pub trait HostResolver: Send + Sync {
    async fn resolve_host(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, CoreError>;
}

/// SMTP delivery strategy using `lettre` (`tokio1-rustls-tls`).
#[derive(Clone)]
pub struct SmtpNotificationStrategy {
    timeout: Duration,
    allow_localhost: bool,
    ssrf_allowlist_hosts: Vec<String>,
    resolver: Option<Arc<dyn HostResolver>>,
}

impl fmt::Debug for SmtpNotificationStrategy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpNotificationStrategy")
            .field("timeout", &self.timeout)
            .field("allow_localhost", &self.allow_localhost)
            .field("ssrf_allowlist_hosts", &self.ssrf_allowlist_hosts)
            .finish()
    }
}

impl Default for SmtpNotificationStrategy {
    fn default() -> Self {
        Self::new(Duration::from_secs(DEFAULT_SMTP_TIMEOUT_SECS))
    }
}

impl SmtpNotificationStrategy {
    /// Creates an `SmtpNotificationStrategy` with a bounded connection/send timeout.
    #[must_use]
    pub const fn new(timeout: Duration) -> Self {
        Self {
            timeout,
            allow_localhost: false,
            ssrf_allowlist_hosts: Vec::new(),
            resolver: None,
        }
    }

    /// Configures whether loopback SMTP hosts (`127.0.0.1`, `localhost`, `::1`) are permitted.
    #[must_use]
    pub const fn with_allow_localhost(mut self, allow: bool) -> Self {
        self.allow_localhost = allow;
        self
    }

    /// Configures explicit SSRF-allowlisted SMTP relay hosts (e.g., internal RFC1918 relays).
    /// Cloud metadata and link-local addresses remain unconditionally blocked.
    #[must_use]
    pub fn with_ssrf_allowlist_hosts(mut self, hosts: Vec<String>) -> Self {
        self.ssrf_allowlist_hosts = hosts;
        self
    }

    /// Attaches a custom [`HostResolver`] (primarily for deterministic DNS SSRF tests).
    #[must_use]
    pub fn with_resolver(mut self, resolver: Arc<dyn HostResolver>) -> Self {
        self.resolver = Some(resolver);
        self
    }

    /// Parses a JSON value into a `SmtpChannelConfig`.
    pub fn parse_config(
        channel_config_json: &serde_json::Value,
    ) -> Result<SmtpChannelConfig, CoreError> {
        serde_json::from_value::<SmtpChannelConfig>(channel_config_json.clone()).map_err(|err| {
            CoreError::InvalidConfig(format!("invalid SMTP channel config JSON: {err}"))
        })
    }

    /// Validates that required fields are syntactically valid, SSRF-safe, and TLS policy is safe
    /// (loopback hosts blocked by default).
    pub fn validate_config(config: &SmtpChannelConfig) -> Result<(), CoreError> {
        Self::validate_config_with_options(config, false)
    }

    /// Validates SMTP config with explicit loopback host policy.
    pub fn validate_config_with_options(
        config: &SmtpChannelConfig,
        allow_localhost: bool,
    ) -> Result<(), CoreError> {
        Self::validate_config_with_allowlist(config, allow_localhost, &[])
    }

    /// Validates SMTP config with explicit loopback host policy and `SSRF_ALLOWLIST_HOSTS`.
    pub fn validate_config_with_allowlist(
        config: &SmtpChannelConfig,
        allow_localhost: bool,
        ssrf_allowlist_hosts: &[String],
    ) -> Result<(), CoreError> {
        let host = config.host.trim();
        if host.is_empty() || host.chars().any(char::is_whitespace) {
            return Err(CoreError::InvalidConfig(
                "SMTP host must be non-empty and contain no whitespace".to_owned(),
            ));
        }
        validate_smtp_host_with_allowlist(host, allow_localhost, ssrf_allowlist_hosts)?;
        if config.port == 0 {
            return Err(CoreError::InvalidConfig(
                "SMTP port must be greater than 0".to_owned(),
            ));
        }
        if config.use_tls == Some(false)
            && config.use_starttls == Some(false)
            && !config.allow_insecure_plain
        {
            return Err(CoreError::InvalidConfig(
                "refusing plaintext SMTP without allow_insecure_plain=true".to_owned(),
            ));
        }

        let effective_from = config.effective_from();
        if effective_from.is_empty() {
            return Err(CoreError::InvalidConfig(
                "SMTP sender address ('from' or 'username') cannot be empty".to_owned(),
            ));
        }
        let _ = parse_mailbox(effective_from, "from")?;

        if config.to.is_empty() {
            return Err(CoreError::InvalidConfig(
                "SMTP recipient list 'to' cannot be empty".to_owned(),
            ));
        }
        for recipient in &config.to {
            let _ = parse_mailbox(recipient, "to")?;
        }

        Ok(())
    }

    /// Builds a dual-part (`text/plain` + `text/html`) MIME `lettre::Message`.
    pub fn build_message(
        config: &SmtpChannelConfig,
        alert: &RenderedAlert,
    ) -> Result<Message, CoreError> {
        let from_mailbox = parse_mailbox(config.effective_from(), "from")?;
        let mut builder = Message::builder()
            .from(from_mailbox)
            .subject(alert.subject.trim());

        for recipient in &config.to {
            builder = builder.to(parse_mailbox(recipient, "to")?);
        }

        builder
            .multipart(
                MultiPart::alternative()
                    .singlepart(SinglePart::plain(alert.text_body.clone()))
                    .singlepart(SinglePart::html(alert.html_body.clone())),
            )
            .map_err(|err| CoreError::Internal(format!("failed to build SMTP MIME message: {err}")))
    }

    /// Builds a `lettre::AsyncSmtpTransport` according to `SmtpChannelConfig::tls_mode()`.
    pub fn build_transport(
        &self,
        config: &SmtpChannelConfig,
    ) -> Result<AsyncSmtpTransport<Tokio1Executor>, CoreError> {
        let host = config.host.trim();
        let mut builder = match config.tls_mode() {
            SmtpTlsMode::Plain => AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host),
            SmtpTlsMode::ImplicitTls => {
                AsyncSmtpTransport::<Tokio1Executor>::relay(host).map_err(|err| {
                    CoreError::InvalidConfig(format!(
                        "failed to configure implicit TLS SMTP: {err}"
                    ))
                })?
            }
            SmtpTlsMode::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(host)
                .map_err(|err| {
                    CoreError::InvalidConfig(format!("failed to configure STARTTLS SMTP: {err}"))
                })?,
        };

        builder = builder.port(config.port).timeout(Some(self.timeout));

        if !config.username.trim().is_empty() && !config.password.is_empty() {
            builder = builder.credentials(Credentials::new(
                config.username.trim().to_owned(),
                config.password.clone(),
            ));
        }

        Ok(builder.build())
    }
}

fn normalize_host_for_ssrf(host: &str) -> &str {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
}

fn is_host_allowlisted(normalized_host: &str, ssrf_allowlist_hosts: &[String]) -> bool {
    let lower = normalized_host.to_ascii_lowercase();
    ssrf_allowlist_hosts.iter().any(|allowed| {
        let norm_allowed = normalize_host_for_ssrf(allowed).to_ascii_lowercase();
        !norm_allowed.is_empty() && norm_allowed == lower
    })
}

fn is_inet_aton_numeric_part(part: &str) -> bool {
    if part.is_empty() {
        return false;
    }
    if let Some(hex_body) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        return !hex_body.is_empty() && hex_body.bytes().all(|b| b.is_ascii_hexdigit());
    }
    part.bytes().all(|b| b.is_ascii_digit())
}

fn is_non_canonical_ipv4_literal(stripped: &str) -> bool {
    if stripped.parse::<Ipv4Addr>().is_ok() {
        return false;
    }
    let parts: Vec<&str> = stripped.split('.').collect();
    (1..=4).contains(&parts.len()) && parts.iter().all(|p| is_inet_aton_numeric_part(p))
}

fn validate_ipv4_ssrf(
    ip: Ipv4Addr,
    raw_host: &str,
    allow_localhost: bool,
    allowlisted: bool,
) -> Result<(), CoreError> {
    let octets = ip.octets();
    let is_alibaba_metadata = octets == [100, 100, 100, 200];
    if ip.is_link_local()
        || is_alibaba_metadata
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
    {
        return Err(CoreError::SsrfBlocked(format!(
            "private, link-local, or metadata SMTP host '{raw_host}' is blocked"
        )));
    }
    if ip.is_loopback() {
        if allow_localhost || allowlisted {
            return Ok(());
        }
        return Err(CoreError::SsrfBlocked(format!(
            "loopback SMTP host '{raw_host}' is blocked"
        )));
    }
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    if octets[0] == 0 || ip.is_private() || is_cgnat {
        if allowlisted && octets[0] != 0 {
            return Ok(());
        }
        return Err(CoreError::SsrfBlocked(format!(
            "private, link-local, or metadata SMTP host '{raw_host}' is blocked"
        )));
    }
    Ok(())
}

fn validate_ipv6_ssrf(
    ip: Ipv6Addr,
    raw_host: &str,
    allow_localhost: bool,
    allowlisted: bool,
) -> Result<(), CoreError> {
    if ip.is_loopback() {
        if allow_localhost || allowlisted {
            return Ok(());
        }
        return Err(CoreError::SsrfBlocked(format!(
            "loopback SMTP host '{raw_host}' is blocked"
        )));
    }
    if ip.is_unspecified() || ip.is_multicast() || ip.is_unicast_link_local() {
        return Err(CoreError::SsrfBlocked(format!(
            "private, link-local, or metadata SMTP host '{raw_host}' is blocked"
        )));
    }
    if ip.is_unique_local() {
        if allowlisted {
            return Ok(());
        }
        return Err(CoreError::SsrfBlocked(format!(
            "private, link-local, or metadata SMTP host '{raw_host}' is blocked"
        )));
    }
    if let Some(v4) = ip.to_ipv4() {
        return validate_ipv4_ssrf(v4, raw_host, allow_localhost, allowlisted);
    }
    Ok(())
}

fn validate_smtp_host_with_allowlist(
    host: &str,
    allow_localhost: bool,
    ssrf_allowlist_hosts: &[String],
) -> Result<(), CoreError> {
    let stripped = normalize_host_for_ssrf(host);
    if stripped.contains('%') {
        return Err(CoreError::SsrfBlocked(format!(
            "SMTP host '{host}' containing an IPv6 zone ID is blocked"
        )));
    }

    let lower = stripped.to_ascii_lowercase();
    if lower == "169.254.169.254"
        || lower == "100.100.100.200"
        || lower == "metadata.google.internal"
        || lower == "metadata.goog"
    {
        return Err(CoreError::SsrfBlocked(format!(
            "metadata SMTP host '{host}' is blocked"
        )));
    }

    if is_non_canonical_ipv4_literal(stripped) {
        return Err(CoreError::SsrfBlocked(format!(
            "non-canonical IPv4 SMTP host '{host}' is blocked"
        )));
    }

    let allowlisted = is_host_allowlisted(stripped, ssrf_allowlist_hosts);

    if lower == "localhost" || lower.ends_with(".localhost") || lower == "localhost.localdomain" {
        if allow_localhost || allowlisted {
            return Ok(());
        }
        return Err(CoreError::SsrfBlocked(format!(
            "loopback SMTP host '{host}' is blocked"
        )));
    }

    if let Ok(ip) = stripped.parse::<IpAddr>() {
        match ip {
            IpAddr::V4(v4) => validate_ipv4_ssrf(v4, host, allow_localhost, allowlisted)?,
            IpAddr::V6(v6) => validate_ipv6_ssrf(v6, host, allow_localhost, allowlisted)?,
        }
    } else if stripped.contains(':') {
        return Err(CoreError::SsrfBlocked(format!(
            "malformed IPv6 SMTP host '{host}' is blocked"
        )));
    }
    Ok(())
}

/// Validates resolved IP addresses for an SMTP host against SSRF rules.
pub fn validate_resolved_ips(
    raw_host: &str,
    ips: impl IntoIterator<Item = IpAddr>,
    allow_localhost: bool,
    ssrf_allowlist_hosts: &[String],
) -> Result<(), CoreError> {
    let stripped = normalize_host_for_ssrf(raw_host);
    let allowlisted = is_host_allowlisted(stripped, ssrf_allowlist_hosts);
    for ip in ips {
        match ip {
            IpAddr::V4(v4) => validate_ipv4_ssrf(v4, raw_host, allow_localhost, allowlisted)?,
            IpAddr::V6(v6) => validate_ipv6_ssrf(v6, raw_host, allow_localhost, allowlisted)?,
        }
    }
    Ok(())
}

async fn validate_resolved_host(
    host: &str,
    port: u16,
    allow_localhost: bool,
    ssrf_allowlist_hosts: &[String],
    resolver: Option<&dyn HostResolver>,
) -> Result<(), CoreError> {
    validate_smtp_host_with_allowlist(host, allow_localhost, ssrf_allowlist_hosts)?;
    let stripped = normalize_host_for_ssrf(host);
    if stripped.parse::<IpAddr>().is_ok() {
        return Ok(());
    }

    let ips: Vec<IpAddr> = match resolver {
        Some(custom) => custom.resolve_host(stripped, port).await?,
        None => tokio::net::lookup_host((stripped, port))
            .await
            .map_err(|err| {
                CoreError::Upstream(format!("failed to resolve SMTP host '{host}': {err}"))
            })?
            .map(|addr| addr.ip())
            .collect(),
    };

    validate_resolved_ips(host, ips, allow_localhost, ssrf_allowlist_hosts)
}

fn parse_mailbox(raw: &str, field: &str) -> Result<Mailbox, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidConfig(format!(
            "SMTP '{field}' address cannot be empty"
        )));
    }
    trimmed.parse::<Mailbox>().map_err(|err| {
        CoreError::InvalidConfig(format!("invalid SMTP '{field}' email address: {err}"))
    })
}

#[async_trait]
impl NotificationStrategy for SmtpNotificationStrategy {
    fn channel_type(&self) -> NotificationChannelType {
        NotificationChannelType::Smtp
    }

    async fn send(
        &self,
        channel_config_json: &serde_json::Value,
        alert: &RenderedAlert,
    ) -> Result<(), CoreError> {
        let cfg = Self::parse_config(channel_config_json)?;
        Self::validate_config_with_allowlist(
            &cfg,
            self.allow_localhost,
            &self.ssrf_allowlist_hosts,
        )?;
        validate_resolved_host(
            cfg.host.trim(),
            cfg.port,
            self.allow_localhost,
            &self.ssrf_allowlist_hosts,
            self.resolver.as_deref(),
        )
        .await?;
        let message = Self::build_message(&cfg, alert)?;
        let transport = self.build_transport(&cfg)?;

        transport.send(message).await.map_err(|err| {
            if err.is_timeout() {
                CoreError::UpstreamTimeout(format!(
                    "SMTP delivery to {}:{} timed out: {err}",
                    cfg.host.trim(),
                    cfg.port
                ))
            } else {
                CoreError::Upstream(format!(
                    "SMTP delivery to {}:{} failed: {err}",
                    cfg.host.trim(),
                    cfg.port
                ))
            }
        })?;

        Ok(())
    }
}
