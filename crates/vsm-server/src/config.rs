//! Runtime configuration loading, validation, and 163 Mail SMTP bootstrap defaults.

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use url::Url;
use vsm_core::constants::{
    CRYPTO_KEY_BYTE_LEN, DEFAULT_DISCOVERY_INTERVAL_SECS, DEFAULT_GROUP_CONCURRENCY,
    DEFAULT_POLL_INTERVAL_SECS, DEFAULT_POLL_JITTER_SECS, DEFAULT_PRICE_COOLDOWN_SECS,
    DEFAULT_REDIS_KEY_PREFIX, DEFAULT_RESTOCK_COOLDOWN_SECS, DEFAULT_SMTP_IMPLICIT_TLS_PORT,
    FAULT_ALERT_CONSECUTIVE_FAILURES, SECRET_MASK_REDACTED_PLACEHOLDER,
};
use vsm_core::crypto::{parse_master_key_b64, EnvelopeCipher};
use vsm_core::domain::AuthMode;
use vsm_core::error::CoreError;
use vsm_core::notifiers::smtp::SmtpChannelConfig;
use vsm_core::url_guard::validate_http_url;

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:8080";
const DEFAULT_PUBLIC_BASE_URL: &str = "http://localhost:5173";
const DEFAULT_CSTSERVER_BASE_URL: &str = "https://cstserver.com";
const DEFAULT_PIPELINE_MAX_RETRIES: u32 = 2;
const DEFAULT_PIPELINE_CIRCUIT_OPEN_SECS: u64 = 30;
const DEFAULT_PIPELINE_CIRCUIT_FAILURE_THRESHOLD: u32 = 5;
const DEFAULT_ADMIN_OIDC_GROUPS: &str = "authentik Admins,admin";
const DEFAULT_TOKIO_WORKER_THREADS: usize = 2;
const DEFAULT_PG_MAX_CONNECTIONS_V12: u32 = 2;
const DEFAULT_PG_FLUSH_INTERVAL_SECS: u64 = 600;

/// Optional startup SMTP bootstrap configuration parsed from environment variables.
#[derive(Clone, PartialEq, Eq)]
pub struct SmtpBootstrapConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
    pub from: String,
    pub to: Vec<String>,
    pub use_tls: bool,
    pub use_starttls: bool,
    pub allow_insecure_plain: bool,
}

impl SmtpBootstrapConfig {
    /// Converts this bootstrap config into the encrypted channel JSON schema.
    #[must_use]
    pub fn to_channel_config(&self) -> SmtpChannelConfig {
        SmtpChannelConfig {
            host: self.host.clone(),
            port: self.port,
            username: self.username.clone(),
            password: self.password.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            use_starttls: Some(self.use_starttls),
            use_tls: Some(self.use_tls),
            allow_insecure_plain: self.allow_insecure_plain,
        }
    }
}

impl fmt::Debug for SmtpBootstrapConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmtpBootstrapConfig")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &SECRET_MASK_REDACTED_PLACEHOLDER)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("use_tls", &self.use_tls)
            .field("use_starttls", &self.use_starttls)
            .field("allow_insecure_plain", &self.allow_insecure_plain)
            .finish()
    }
}

/// Complete server configuration with secret-redacted `Debug` formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerConfig {
    pub server_bind_addr: String,
    pub public_base_url: String,
    pub static_dir: Option<PathBuf>,
    pub database_url: Option<String>,
    pub pg_max_connections: u32,
    pub pg_flush_interval_secs: u64,
    pub redis_url: Option<String>,
    pub redis_key_prefix: String,
    pub master_key_b64: Option<String>,
    pub auth_mode: AuthMode,
    pub oidc_issuer_url: Option<String>,
    pub oidc_client_id: Option<String>,
    pub oidc_audience: Option<String>,
    pub admin_oidc_groups: Vec<String>,
    pub admin_emails: Vec<String>,
    pub admin_oidc_subs: Vec<String>,
    pub poll_concurrency: usize,
    pub poll_interval_secs: u64,
    pub poll_jitter_secs: u64,
    pub discovery_interval_secs: u64,
    pub restock_cooldown_secs: i32,
    pub price_cooldown_secs: i32,
    pub fault_alert_threshold: i32,
    pub outbound_proxy_url: Option<String>,
    pub ssrf_allowlist_hosts: Vec<String>,
    pub cstserver_base_url: String,
    pub cstserver_public_base_url: String,
    pub pipeline_max_retries: u32,
    pub pipeline_circuit_open_secs: u64,
    pub pipeline_circuit_failure_threshold: u32,
    pub smtp_allow_localhost: bool,
    pub tokio_worker_threads: usize,
    pub smtp_bootstrap: Option<SmtpBootstrapConfig>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            server_bind_addr: DEFAULT_BIND_ADDR.to_owned(),
            public_base_url: DEFAULT_PUBLIC_BASE_URL.to_owned(),
            static_dir: None,
            database_url: None,
            pg_max_connections: DEFAULT_PG_MAX_CONNECTIONS_V12,
            pg_flush_interval_secs: DEFAULT_PG_FLUSH_INTERVAL_SECS,
            redis_url: None,
            redis_key_prefix: DEFAULT_REDIS_KEY_PREFIX.to_owned(),
            master_key_b64: None,
            auth_mode: AuthMode::DevBypass,
            oidc_issuer_url: None,
            oidc_client_id: None,
            oidc_audience: None,
            admin_oidc_groups: parse_csv_lowercased(DEFAULT_ADMIN_OIDC_GROUPS),
            admin_emails: Vec::new(),
            admin_oidc_subs: Vec::new(),
            poll_concurrency: DEFAULT_GROUP_CONCURRENCY,
            poll_interval_secs: DEFAULT_POLL_INTERVAL_SECS,
            poll_jitter_secs: DEFAULT_POLL_JITTER_SECS,
            discovery_interval_secs: DEFAULT_DISCOVERY_INTERVAL_SECS,
            restock_cooldown_secs: DEFAULT_RESTOCK_COOLDOWN_SECS,
            price_cooldown_secs: DEFAULT_PRICE_COOLDOWN_SECS,
            fault_alert_threshold: FAULT_ALERT_CONSECUTIVE_FAILURES,
            outbound_proxy_url: None,
            ssrf_allowlist_hosts: Vec::new(),
            cstserver_base_url: DEFAULT_CSTSERVER_BASE_URL.to_owned(),
            cstserver_public_base_url: DEFAULT_CSTSERVER_BASE_URL.to_owned(),
            pipeline_max_retries: DEFAULT_PIPELINE_MAX_RETRIES,
            pipeline_circuit_open_secs: DEFAULT_PIPELINE_CIRCUIT_OPEN_SECS,
            pipeline_circuit_failure_threshold: DEFAULT_PIPELINE_CIRCUIT_FAILURE_THRESHOLD,
            smtp_allow_localhost: false,
            tokio_worker_threads: DEFAULT_TOKIO_WORKER_THREADS,
            smtp_bootstrap: None,
        }
    }
}

impl fmt::Debug for ServerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerConfig")
            .field("server_bind_addr", &self.server_bind_addr)
            .field("public_base_url", &self.public_base_url)
            .field("static_dir", &self.static_dir)
            .field(
                "database_url",
                &self
                    .database_url
                    .as_ref()
                    .map(|_| SECRET_MASK_REDACTED_PLACEHOLDER),
            )
            .field("pg_max_connections", &self.pg_max_connections)
            .field("pg_flush_interval_secs", &self.pg_flush_interval_secs)
            .field(
                "redis_url",
                &self
                    .redis_url
                    .as_ref()
                    .map(|_| SECRET_MASK_REDACTED_PLACEHOLDER),
            )
            .field("redis_key_prefix", &self.redis_key_prefix)
            .field(
                "master_key_b64",
                &self
                    .master_key_b64
                    .as_ref()
                    .map(|_| SECRET_MASK_REDACTED_PLACEHOLDER),
            )
            .field("auth_mode", &self.auth_mode)
            .field("oidc_issuer_url", &self.oidc_issuer_url)
            .field("oidc_client_id", &self.oidc_client_id)
            .field("oidc_audience", &self.oidc_audience)
            .field("admin_oidc_groups", &self.admin_oidc_groups)
            .field("admin_emails", &self.admin_emails)
            .field("admin_oidc_subs", &self.admin_oidc_subs)
            .field("poll_concurrency", &self.poll_concurrency)
            .field("poll_interval_secs", &self.poll_interval_secs)
            .field("poll_jitter_secs", &self.poll_jitter_secs)
            .field("discovery_interval_secs", &self.discovery_interval_secs)
            .field("restock_cooldown_secs", &self.restock_cooldown_secs)
            .field("price_cooldown_secs", &self.price_cooldown_secs)
            .field("fault_alert_threshold", &self.fault_alert_threshold)
            .field(
                "outbound_proxy_url",
                &self
                    .outbound_proxy_url
                    .as_deref()
                    .map(redact_proxy_url_credentials),
            )
            .field("ssrf_allowlist_hosts", &self.ssrf_allowlist_hosts)
            .field("cstserver_base_url", &self.cstserver_base_url)
            .field("cstserver_public_base_url", &self.cstserver_public_base_url)
            .field("pipeline_max_retries", &self.pipeline_max_retries)
            .field(
                "pipeline_circuit_open_secs",
                &self.pipeline_circuit_open_secs,
            )
            .field(
                "pipeline_circuit_failure_threshold",
                &self.pipeline_circuit_failure_threshold,
            )
            .field("smtp_allow_localhost", &self.smtp_allow_localhost)
            .field("tokio_worker_threads", &self.tokio_worker_threads)
            .field("smtp_bootstrap", &self.smtp_bootstrap)
            .finish()
    }
}

impl ServerConfig {
    /// Loads configuration from process environment variables.
    pub fn from_env() -> Result<Self, CoreError> {
        Self::from_lookup(|key| env::var(key).ok())
    }

    /// Loads configuration from an explicit key-value map (primarily for tests).
    pub fn from_map(map: &HashMap<String, String>) -> Result<Self, CoreError> {
        Self::from_lookup(|key| map.get(key).cloned())
    }

    /// Loads configuration using a custom environment lookup closure.
    pub fn from_lookup<F>(lookup: F) -> Result<Self, CoreError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let get = |key: &str| -> Option<String> {
            lookup(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
        };

        let server_bind_addr =
            get("SERVER_BIND_ADDR").unwrap_or_else(|| DEFAULT_BIND_ADDR.to_owned());
        let public_base_url =
            get("PUBLIC_BASE_URL").unwrap_or_else(|| DEFAULT_PUBLIC_BASE_URL.to_owned());
        let static_dir = get("STATIC_DIR").map(PathBuf::from);
        let database_url = get("DATABASE_URL");
        let pg_max_connections = parse_u32_or_default(
            "PG_MAX_CONNECTIONS",
            get("PG_MAX_CONNECTIONS").as_deref(),
            DEFAULT_PG_MAX_CONNECTIONS_V12,
        )?
        .max(1);
        let pg_flush_interval_secs = parse_u64_or_default(
            "PG_FLUSH_INTERVAL_SECS",
            get("PG_FLUSH_INTERVAL_SECS").as_deref(),
            DEFAULT_PG_FLUSH_INTERVAL_SECS,
        )?;

        let redis_url = get("REDIS_URL");
        let redis_key_prefix =
            get("REDIS_KEY_PREFIX").unwrap_or_else(|| DEFAULT_REDIS_KEY_PREFIX.to_owned());
        let master_key_b64 = get("APP_MASTER_KEY_B64");

        let auth_mode = match get("AUTH_MODE") {
            Some(raw) => raw.parse::<AuthMode>()?,
            None => AuthMode::DevBypass,
        };
        let oidc_issuer_url = get("OIDC_ISSUER_URL");
        let oidc_client_id = get("OIDC_CLIENT_ID");
        let oidc_audience = get("OIDC_AUDIENCE").or_else(|| oidc_client_id.clone());

        let admin_oidc_groups = parse_csv_lowercased(
            get("ADMIN_OIDC_GROUPS")
                .as_deref()
                .unwrap_or(DEFAULT_ADMIN_OIDC_GROUPS),
        );
        let admin_emails = get("ADMIN_EMAILS")
            .map(|raw| parse_csv_lowercased(&raw))
            .unwrap_or_default();
        let admin_oidc_subs = get("ADMIN_OIDC_SUBS")
            .map(|raw| parse_csv_trimmed(&raw))
            .unwrap_or_default();

        let poll_concurrency = parse_usize_or_default(
            "POLL_CONCURRENCY",
            get("POLL_CONCURRENCY").as_deref(),
            DEFAULT_GROUP_CONCURRENCY,
        )?
        .max(1);
        let poll_interval_secs = parse_u64_or_default(
            "POLL_INTERVAL_SECS",
            get("POLL_INTERVAL_SECS").as_deref(),
            DEFAULT_POLL_INTERVAL_SECS,
        )?;
        let poll_jitter_secs = parse_u64_or_default(
            "POLL_JITTER_SECS",
            get("POLL_JITTER_SECS").as_deref(),
            DEFAULT_POLL_JITTER_SECS,
        )?;
        let discovery_interval_secs = parse_u64_or_default(
            "DISCOVERY_INTERVAL_SECS",
            get("DISCOVERY_INTERVAL_SECS").as_deref(),
            DEFAULT_DISCOVERY_INTERVAL_SECS,
        )?;
        let restock_cooldown_secs = parse_i32_or_default(
            "RESTOCK_COOLDOWN_SECS",
            get("RESTOCK_COOLDOWN_SECS").as_deref(),
            DEFAULT_RESTOCK_COOLDOWN_SECS,
        )?;
        let price_cooldown_secs = parse_i32_or_default(
            "PRICE_COOLDOWN_SECS",
            get("PRICE_COOLDOWN_SECS").as_deref(),
            DEFAULT_PRICE_COOLDOWN_SECS,
        )?;
        let fault_alert_threshold = parse_i32_or_default(
            "FAULT_ALERT_THRESHOLD",
            get("FAULT_ALERT_THRESHOLD").as_deref(),
            FAULT_ALERT_CONSECUTIVE_FAILURES,
        )?;

        let outbound_proxy_url = get("OUTBOUND_PROXY_URL");
        let ssrf_allowlist_hosts = get("SSRF_ALLOWLIST_HOSTS")
            .map(|raw| parse_csv_lowercased(&raw))
            .unwrap_or_default();
        let cstserver_base_url =
            get("CSTSERVER_BASE_URL").unwrap_or_else(|| DEFAULT_CSTSERVER_BASE_URL.to_owned());
        let cstserver_public_base_url = get("CSTSERVER_PUBLIC_BASE_URL")
            .unwrap_or_else(|| DEFAULT_CSTSERVER_BASE_URL.to_owned());
        let pipeline_max_retries = parse_u32_or_default(
            "PIPELINE_MAX_RETRIES",
            get("PIPELINE_MAX_RETRIES").as_deref(),
            DEFAULT_PIPELINE_MAX_RETRIES,
        )?;
        let pipeline_circuit_open_secs = parse_u64_or_default(
            "PIPELINE_CIRCUIT_OPEN_SECS",
            get("PIPELINE_CIRCUIT_OPEN_SECS").as_deref(),
            DEFAULT_PIPELINE_CIRCUIT_OPEN_SECS,
        )?;
        let pipeline_circuit_failure_threshold = parse_u32_or_default(
            "PIPELINE_CIRCUIT_FAILURE_THRESHOLD",
            get("PIPELINE_CIRCUIT_FAILURE_THRESHOLD").as_deref(),
            DEFAULT_PIPELINE_CIRCUIT_FAILURE_THRESHOLD,
        )?;
        let smtp_allow_localhost = parse_optional_bool(
            "SMTP_ALLOW_LOCALHOST",
            get("SMTP_ALLOW_LOCALHOST").as_deref(),
        )?
        .unwrap_or(false);
        let tokio_worker_threads = parse_usize_or_default(
            "TOKIO_WORKER_THREADS",
            get("TOKIO_WORKER_THREADS").as_deref(),
            DEFAULT_TOKIO_WORKER_THREADS,
        )?
        .max(1);

        let smtp_bootstrap = parse_smtp_bootstrap(&get)?;

        Ok(Self {
            server_bind_addr,
            public_base_url,
            static_dir,
            database_url,
            pg_max_connections,
            pg_flush_interval_secs,
            redis_url,
            redis_key_prefix,
            master_key_b64,
            auth_mode,
            oidc_issuer_url,
            oidc_client_id,
            oidc_audience,
            admin_oidc_groups,
            admin_emails,
            admin_oidc_subs,
            poll_concurrency,
            poll_interval_secs,
            poll_jitter_secs,
            discovery_interval_secs,
            restock_cooldown_secs,
            price_cooldown_secs,
            fault_alert_threshold,
            outbound_proxy_url,
            ssrf_allowlist_hosts,
            cstserver_base_url,
            cstserver_public_base_url,
            pipeline_max_retries,
            pipeline_circuit_open_secs,
            pipeline_circuit_failure_threshold,
            smtp_allow_localhost,
            tokio_worker_threads,
            smtp_bootstrap,
        })
    }

    /// Returns the effective OIDC audience (`OIDC_AUDIENCE` falling back to `OIDC_CLIENT_ID`).
    #[must_use]
    pub fn effective_oidc_audience(&self) -> Option<&str> {
        self.oidc_audience
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.oidc_client_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    /// Validates configuration invariants before starting the server.
    pub fn validate(&self) -> Result<(), CoreError> {
        self.server_bind_addr.parse::<SocketAddr>().map_err(|err| {
            CoreError::InvalidConfig(format!(
                "SERVER_BIND_ADDR '{}' is not a valid socket address: {err}",
                self.server_bind_addr
            ))
        })?;

        if self.pg_max_connections == 0 {
            return Err(CoreError::InvalidConfig(
                "PG_MAX_CONNECTIONS must be at least 1".to_owned(),
            ));
        }
        if self.pg_flush_interval_secs == 0 {
            return Err(CoreError::InvalidConfig(
                "PG_FLUSH_INTERVAL_SECS must be at least 1".to_owned(),
            ));
        }
        if self.poll_interval_secs == 0 {
            return Err(CoreError::InvalidConfig(
                "POLL_INTERVAL_SECS must be at least 1".to_owned(),
            ));
        }
        if self.discovery_interval_secs == 0 {
            return Err(CoreError::InvalidConfig(
                "DISCOVERY_INTERVAL_SECS must be at least 1".to_owned(),
            ));
        }
        if self.restock_cooldown_secs < 0 || self.price_cooldown_secs < 0 {
            return Err(CoreError::InvalidConfig(
                "cooldown seconds must be non-negative".to_owned(),
            ));
        }
        if self.fault_alert_threshold < 1 {
            return Err(CoreError::InvalidConfig(
                "FAULT_ALERT_THRESHOLD must be at least 1".to_owned(),
            ));
        }
        if self.pipeline_circuit_failure_threshold < 1 {
            return Err(CoreError::InvalidConfig(
                "PIPELINE_CIRCUIT_FAILURE_THRESHOLD must be at least 1".to_owned(),
            ));
        }
        let _ = validate_http_url(&self.cstserver_base_url).map_err(|err| {
            CoreError::InvalidConfig(format!("invalid CSTSERVER_BASE_URL: {err}"))
        })?;
        let _ = validate_http_url(&self.cstserver_public_base_url).map_err(|err| {
            CoreError::InvalidConfig(format!("invalid CSTSERVER_PUBLIC_BASE_URL: {err}"))
        })?;

        if let Some(ref key_b64) = self.master_key_b64 {
            parse_master_key_b64(key_b64)?;
        }

        if self.auth_mode == AuthMode::Oidc {
            if self.master_key_b64.is_none() {
                return Err(CoreError::InvalidConfig(
                    "APP_MASTER_KEY_B64 is required when AUTH_MODE=oidc".to_owned(),
                ));
            }
            let issuer = self.oidc_issuer_url.as_deref().ok_or_else(|| {
                CoreError::InvalidConfig(
                    "OIDC_ISSUER_URL is required when AUTH_MODE=oidc".to_owned(),
                )
            })?;
            let parsed = Url::parse(issuer).map_err(|err| {
                CoreError::InvalidConfig(format!("invalid OIDC_ISSUER_URL '{issuer}': {err}"))
            })?;
            if parsed.scheme() != "http" && parsed.scheme() != "https" {
                return Err(CoreError::InvalidConfig(
                    "OIDC_ISSUER_URL must use http or https scheme".to_owned(),
                ));
            }
            if self
                .oidc_client_id
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            {
                return Err(CoreError::InvalidConfig(
                    "OIDC_CLIENT_ID is required when AUTH_MODE=oidc".to_owned(),
                ));
            }
        }

        if let Some(ref proxy_url) = self.outbound_proxy_url {
            let parsed = Url::parse(proxy_url).map_err(|err| {
                CoreError::InvalidConfig(format!("invalid OUTBOUND_PROXY_URL: {err}"))
            })?;
            match parsed.scheme() {
                "http" | "https" | "socks5" | "socks5h" => {}
                other => {
                    return Err(CoreError::InvalidConfig(format!(
                        "unsupported OUTBOUND_PROXY_URL scheme '{other}'"
                    )));
                }
            }
        }

        if let Some(ref static_dir) = self.static_dir {
            if !static_dir.is_dir() {
                return Err(CoreError::InvalidConfig(format!(
                    "STATIC_DIR '{}' does not exist or is not a directory",
                    static_dir.display()
                )));
            }
            let index = static_dir.join("index.html");
            if !index.is_file() {
                return Err(CoreError::InvalidConfig(format!(
                    "STATIC_DIR '{}' is missing index.html",
                    static_dir.display()
                )));
            }
        }

        Ok(())
    }

    /// Builds `EnvelopeCipher` from `APP_MASTER_KEY_B64`, or uses a deterministic
    /// dev-only fallback key exclusively when `auth_mode == AuthMode::DevBypass`.
    pub fn build_cipher_or_dev_fallback(&self) -> Result<EnvelopeCipher, CoreError> {
        if let Some(ref b64) = self.master_key_b64 {
            return EnvelopeCipher::from_base64(b64);
        }
        if self.auth_mode == AuthMode::DevBypass {
            let digest = Sha256::digest(b"vps-stock-monitor-dev-bypass-local-key");
            let key: [u8; CRYPTO_KEY_BYTE_LEN] = digest.into();
            return Ok(EnvelopeCipher::from_bytes(key));
        }
        Err(CoreError::InvalidConfig(
            "APP_MASTER_KEY_B64 is required when AUTH_MODE=oidc".to_owned(),
        ))
    }
}

/// Resolves TLS and STARTTLS defaults for a given SMTP port and explicit overrides.
///
/// When `port == 465`:
/// - `use_tls = true` and `use_starttls = false` unless explicitly overridden;
///   if `use_starttls_override == Some(true)` and `use_tls_override == None`,
///   `use_tls` switches to `false`.
///
/// When `port != 465`:
/// - `use_tls = false` and `use_starttls = true` unless explicitly overridden;
///   if `use_tls_override == Some(true)` and `use_starttls_override == None`,
///   `use_starttls` switches to `false`.
#[must_use]
pub fn resolve_smtp_tls_flags(
    port: u16,
    use_tls_override: Option<bool>,
    use_starttls_override: Option<bool>,
) -> (bool, bool) {
    if port == DEFAULT_SMTP_IMPLICIT_TLS_PORT {
        let use_starttls = use_starttls_override.unwrap_or(false);
        let use_tls = match use_tls_override {
            Some(v) => v,
            None => !use_starttls,
        };
        (use_tls, use_starttls)
    } else {
        let use_tls = use_tls_override.unwrap_or(false);
        let use_starttls = match use_starttls_override {
            Some(v) => v,
            None => !use_tls,
        };
        (use_tls, use_starttls)
    }
}

fn parse_smtp_bootstrap<'a, F>(get: &F) -> Result<Option<SmtpBootstrapConfig>, CoreError>
where
    F: Fn(&str) -> Option<String> + 'a,
{
    let Some(host) = get("SMTP_HOST") else {
        return Ok(None);
    };

    let port = parse_u16_or_default(
        "SMTP_PORT",
        get("SMTP_PORT").as_deref(),
        DEFAULT_SMTP_IMPLICIT_TLS_PORT,
    )?;
    let username = get("SMTP_USERNAME")
        .or_else(|| get("SMTP_USER"))
        .unwrap_or_default();
    let password = get("SMTP_PASSWORD")
        .or_else(|| get("SMTP_APP_PASSWORD"))
        .unwrap_or_default();

    // 163 Mail requires MAIL FROM == authorized user (`SMTP_USERNAME`).
    let from = get("SMTP_FROM").unwrap_or_else(|| username.clone());
    let to = match get("SMTP_TO") {
        Some(raw) => parse_csv_trimmed(&raw),
        None if !username.is_empty() => vec![username.clone()],
        None => Vec::new(),
    };

    let use_tls_override = parse_optional_bool("SMTP_USE_TLS", get("SMTP_USE_TLS").as_deref())?;
    let use_starttls_override =
        parse_optional_bool("SMTP_USE_STARTTLS", get("SMTP_USE_STARTTLS").as_deref())?;
    let (use_tls, use_starttls) =
        resolve_smtp_tls_flags(port, use_tls_override, use_starttls_override);

    let allow_insecure_plain = parse_optional_bool(
        "SMTP_ALLOW_INSECURE_PLAIN",
        get("SMTP_ALLOW_INSECURE_PLAIN").as_deref(),
    )?
    .unwrap_or(false);

    Ok(Some(SmtpBootstrapConfig {
        host,
        port,
        username,
        password,
        from,
        to,
        use_tls,
        use_starttls,
        allow_insecure_plain,
    }))
}

fn redact_proxy_url_credentials(raw: &str) -> String {
    if let Ok(mut parsed) = Url::parse(raw) {
        if !parsed.username().is_empty() || parsed.password().is_some() {
            let _ = parsed.set_username(SECRET_MASK_REDACTED_PLACEHOLDER);
            let _ = parsed.set_password(None);
            return parsed.to_string();
        }
        return raw.to_owned();
    }
    if raw.contains('@') {
        SECRET_MASK_REDACTED_PLACEHOLDER.to_owned()
    } else {
        raw.to_owned()
    }
}

fn parse_csv_trimmed(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_csv_lowercased(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn parse_u16_or_default(key: &str, raw: Option<&str>, default: u16) -> Result<u16, CoreError> {
    match raw {
        Some(v) => v
            .parse::<u16>()
            .map_err(|err| CoreError::InvalidConfig(format!("invalid {key} '{v}': {err}"))),
        None => Ok(default),
    }
}

fn parse_u32_or_default(key: &str, raw: Option<&str>, default: u32) -> Result<u32, CoreError> {
    match raw {
        Some(v) => v
            .parse::<u32>()
            .map_err(|err| CoreError::InvalidConfig(format!("invalid {key} '{v}': {err}"))),
        None => Ok(default),
    }
}

fn parse_u64_or_default(key: &str, raw: Option<&str>, default: u64) -> Result<u64, CoreError> {
    match raw {
        Some(v) => v
            .parse::<u64>()
            .map_err(|err| CoreError::InvalidConfig(format!("invalid {key} '{v}': {err}"))),
        None => Ok(default),
    }
}

fn parse_i32_or_default(key: &str, raw: Option<&str>, default: i32) -> Result<i32, CoreError> {
    match raw {
        Some(v) => v
            .parse::<i32>()
            .map_err(|err| CoreError::InvalidConfig(format!("invalid {key} '{v}': {err}"))),
        None => Ok(default),
    }
}

fn parse_usize_or_default(
    key: &str,
    raw: Option<&str>,
    default: usize,
) -> Result<usize, CoreError> {
    match raw {
        Some(v) => v
            .parse::<usize>()
            .map_err(|err| CoreError::InvalidConfig(format!("invalid {key} '{v}': {err}"))),
        None => Ok(default),
    }
}

fn parse_optional_bool(key: &str, raw: Option<&str>) -> Result<Option<bool>, CoreError> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => Ok(Some(true)),
            "false" | "0" | "no" => Ok(Some(false)),
            _ => Err(CoreError::InvalidConfig(format!(
                "invalid boolean for {key}: '{v}'"
            ))),
        },
    }
}

#[cfg(test)]
mod tests {
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    use super::*;

    #[test]
    fn default_config_and_dev_fallback_cipher_work() {
        let cfg = ServerConfig::from_map(&HashMap::new()).unwrap();
        assert_eq!(cfg.server_bind_addr, "127.0.0.1:8080");
        assert_eq!(cfg.pg_max_connections, 2);
        assert_eq!(cfg.pg_flush_interval_secs, 600);
        assert_eq!(cfg.redis_key_prefix, "vsm:v1:");
        assert_eq!(cfg.poll_concurrency, 2);
        assert_eq!(cfg.poll_interval_secs, 60);
        assert_eq!(cfg.poll_jitter_secs, 10);
        assert_eq!(cfg.discovery_interval_secs, 21600);
        assert_eq!(cfg.restock_cooldown_secs, 1800);
        assert_eq!(cfg.price_cooldown_secs, 1800);
        assert_eq!(cfg.fault_alert_threshold, 5);
        assert_eq!(cfg.tokio_worker_threads, 2);
        assert_eq!(cfg.auth_mode, AuthMode::DevBypass);
        assert_eq!(cfg.admin_oidc_groups, vec!["authentik admins", "admin"]);

        cfg.validate().unwrap();
        let cipher = cfg.build_cipher_or_dev_fallback().unwrap();
        let enc = cipher.encrypt("hello").unwrap();
        assert_eq!(cipher.decrypt(&enc).unwrap(), "hello");
    }

    #[test]
    fn smtp_163_mail_defaults_and_overrides_work() {
        let mut map = HashMap::new();
        map.insert("SMTP_HOST".to_owned(), "smtp.example.com".to_owned());
        map.insert(
            "SMTP_USERNAME".to_owned(),
            "test-user@example.com".to_owned(),
        );
        map.insert(
            "SMTP_APP_PASSWORD".to_owned(),
            "test_placeholder_pass".to_owned(),
        );

        let cfg = ServerConfig::from_map(&map).unwrap();
        let smtp = cfg.smtp_bootstrap.as_ref().unwrap();
        assert_eq!(smtp.port, 465);
        assert_eq!(smtp.from, "test-user@example.com");
        assert_eq!(smtp.to, vec!["test-user@example.com"]);
        assert!(smtp.use_tls);
        assert!(!smtp.use_starttls);

        // Port 587 defaults to STARTTLS=true, TLS=false
        map.insert("SMTP_PORT".to_owned(), "587".to_owned());
        let cfg_587 = ServerConfig::from_map(&map).unwrap();
        let smtp_587 = cfg_587.smtp_bootstrap.as_ref().unwrap();
        assert!(!smtp_587.use_tls);
        assert!(smtp_587.use_starttls);

        // Explicit STARTTLS override on 465 switches implicit TLS off
        map.insert("SMTP_PORT".to_owned(), "465".to_owned());
        map.insert("SMTP_USE_STARTTLS".to_owned(), "true".to_owned());
        let cfg_override = ServerConfig::from_map(&map).unwrap();
        let smtp_override = cfg_override.smtp_bootstrap.as_ref().unwrap();
        assert!(!smtp_override.use_tls);
        assert!(smtp_override.use_starttls);
    }

    #[test]
    fn debug_redacts_all_sensitive_fields() {
        let mut map = HashMap::new();
        map.insert(
            "DATABASE_URL".to_owned(),
            "postgres://vsm:change_me@db.example.com:5432/vsm".to_owned(),
        );
        map.insert(
            "REDIS_URL".to_owned(),
            "redis://:change_me@redis.example.com:6379/5".to_owned(),
        );
        map.insert(
            "APP_MASTER_KEY_B64".to_owned(),
            STANDARD.encode([0x55u8; CRYPTO_KEY_BYTE_LEN]),
        );
        map.insert("SMTP_HOST".to_owned(), "smtp.example.com".to_owned());
        map.insert("SMTP_USERNAME".to_owned(), "alerts@example.com".to_owned());
        map.insert(
            "SMTP_PASSWORD".to_owned(),
            "test_smtp_secret_value".to_owned(),
        );
        map.insert(
            "OUTBOUND_PROXY_URL".to_owned(),
            "http://proxyuser:proxypass@proxy.example.com:8080".to_owned(),
        );

        let cfg = ServerConfig::from_map(&map).unwrap();
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("change_me"));
        assert!(!debug.contains("db.example.com"));
        assert!(!debug.contains("redis.example.com"));
        assert!(!debug.contains("test_smtp_secret_value"));
        assert!(!debug.contains("proxyuser"));
        assert!(!debug.contains("proxypass"));
        assert!(debug.contains("proxy.example.com"));
        assert!(!debug.contains(&STANDARD.encode([0x55u8; CRYPTO_KEY_BYTE_LEN])));
        assert!(debug.contains(SECRET_MASK_REDACTED_PLACEHOLDER));

        // Proxy URL without credentials should remain intact
        assert_eq!(
            redact_proxy_url_credentials("http://proxy.example.com:8080"),
            "http://proxy.example.com:8080"
        );
    }

    #[test]
    fn oidc_validation_and_audience_fallback_enforce_required_fields() {
        let mut map = HashMap::new();
        map.insert("AUTH_MODE".to_owned(), "oidc".to_owned());
        let missing = ServerConfig::from_map(&map).unwrap();
        assert!(matches!(
            missing.validate(),
            Err(CoreError::InvalidConfig(_))
        ));
        assert!(matches!(
            missing.build_cipher_or_dev_fallback(),
            Err(CoreError::InvalidConfig(_))
        ));

        map.insert(
            "APP_MASTER_KEY_B64".to_owned(),
            STANDARD.encode([0x11u8; CRYPTO_KEY_BYTE_LEN]),
        );
        map.insert(
            "OIDC_ISSUER_URL".to_owned(),
            "https://auth.example.com/application/o/vsm/".to_owned(),
        );
        map.insert("OIDC_CLIENT_ID".to_owned(), "vsm-client".to_owned());
        let valid = ServerConfig::from_map(&map).unwrap();
        valid.validate().unwrap();
        assert_eq!(valid.effective_oidc_audience(), Some("vsm-client"));
        assert!(valid.build_cipher_or_dev_fallback().is_ok());
    }
}
