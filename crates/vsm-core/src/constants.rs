//! Centralized protocol, cache, crypto, polling, and engine constants.

pub const SERVICE_NAME: &str = "vps-stock-monitor";
pub const HEALTH_STATUS_OK: &str = "ok";
pub const HEADER_REQUEST_ID: &str = "x-request-id";
pub const API_PREFIX: &str = "/api/v1";
pub const ROUTE_HEALTH: &str = "/health";

pub const DEFAULT_REDIS_KEY_PREFIX: &str = "vsm:v1:";

pub const CRYPTO_ENVELOPE_PREFIX: &str = "v1:";
pub const CRYPTO_KEY_BYTE_LEN: usize = 32;
pub const CRYPTO_NONCE_BYTE_LEN: usize = 12;

pub const SECRET_MASK_VISIBLE_PREFIX_LEN: usize = 4;
pub const SECRET_MASK_VISIBLE_SUFFIX_LEN: usize = 4;
pub const SECRET_MASK_MIN_PARTIAL_LEN: usize = 10;
pub const SECRET_MASK_REDACTED_PLACEHOLDER: &str = "****";

pub const DEFAULT_RESTOCK_COOLDOWN_SECS: i32 = 1800;
pub const DEFAULT_PRICE_COOLDOWN_SECS: i32 = 1800;
pub const FAULT_ALERT_CONSECUTIVE_FAILURES: i32 = 5;

pub const DEFAULT_POLL_INTERVAL_SECS: u64 = 60;
pub const DEFAULT_POLL_JITTER_SECS: u64 = 10;
pub const DEFAULT_GROUP_CONCURRENCY: usize = 2;
pub const DEFAULT_HEARTBEAT_CHECKPOINT_SECS: u64 = 900;
pub const DEFAULT_DISCOVERY_INTERVAL_SECS: u64 = 21600;

pub const DEFAULT_SMTP_PORT: u16 = 587;
pub const DEFAULT_SMTP_IMPLICIT_TLS_PORT: u16 = 465;
pub const DEFAULT_SMTP_TIMEOUT_SECS: u64 = 30;

pub const DEFAULT_HTTP_TIMEOUT_SECS: u64 = 20;
pub const DEFAULT_PG_MAX_CONNECTIONS: u32 = 5;
