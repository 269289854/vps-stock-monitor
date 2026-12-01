//! Strongly typed domain enums, core entities, and service/API DTOs.

use std::fmt;
use std::str::FromStr;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::constants::SECRET_MASK_REDACTED_PLACEHOLDER;
use crate::error::CoreError;
pub use crate::error::ErrorCode;

macro_rules! define_string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $(
                $variant:ident => $wire:literal
            ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            /// Returns the canonical `snake_case` string value.
            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire),+
                }
            }

            /// Returns all variants of this enum in declaration order.
            #[must_use]
            pub const fn all() -> &'static [Self] {
                &[$(Self::$variant),+]
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = CoreError;

            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                let normalized = raw.trim().to_ascii_lowercase();
                match normalized.as_str() {
                    $($wire => Ok(Self::$variant),)+
                    _ => Err(CoreError::InvalidEnumValue {
                        enum_name: stringify!($name),
                        value: raw.to_owned(),
                    }),
                }
            }
        }
    };
}

define_string_enum! {
    /// Stock availability state for a monitored VPS target.
    pub enum StockStatus {
        Unknown => "unknown",
        InStock => "in_stock",
        OutOfStock => "out_of_stock",
    }
}

define_string_enum! {
    /// Network routing classification for VPS plans and groups.
    pub enum RouteType {
        Cn2Gia => "cn2_gia",
        Cn2Gt => "cn2_gt",
        ChinaPremiumCn2 => "china_premium_cn2",
        ChinaPremium => "china_premium",
        ChinaOptimizedVip => "china_optimized_vip",
        As9929 => "as9929",
        Cmin2 => "cmin2",
        Cmi => "cmi",
        BgpDirect => "bgp_direct",
        Softbank => "softbank",
        Iij => "iij",
        Standard => "standard",
        Residential => "residential",
    }
}

define_string_enum! {
    /// Three-tier inheritance scope for promo codes.
    pub enum PromoScopeType {
        Vendor => "vendor",
        Group => "group",
        Target => "target",
    }
}

define_string_enum! {
    /// Structured numeric discount calculation type (`rate`: 100..=9900 bps, `fixed_amount`: cents > 0).
    pub enum PromoDiscountType {
        Rate => "rate",
        FixedAmount => "fixed_amount",
    }
}

/// Minimum allowed discount rate in basis points (0.1折 = 1%).
pub const MIN_PROMO_DISCOUNT_RATE_BPS: i64 = 100;
/// Maximum allowed discount rate in basis points (9.9折 = 99%).
pub const MAX_PROMO_DISCOUNT_RATE_BPS: i64 = 9900;

/// Validates structured promo discount fields (`(None, None)` or matching `(type, value)` pair).
pub fn validate_promo_discount(
    discount_type: Option<PromoDiscountType>,
    discount_value: Option<i64>,
) -> Result<(), CoreError> {
    match (discount_type, discount_value) {
        (None, None) => Ok(()),
        (Some(PromoDiscountType::Rate), Some(bps)) => {
            if (MIN_PROMO_DISCOUNT_RATE_BPS..=MAX_PROMO_DISCOUNT_RATE_BPS).contains(&bps) {
                Ok(())
            } else {
                Err(CoreError::InvalidInput(format!(
                    "rate discountValue must be between {MIN_PROMO_DISCOUNT_RATE_BPS} and {MAX_PROMO_DISCOUNT_RATE_BPS} basis points (0.1折..9.9折)"
                )))
            }
        }
        (Some(PromoDiscountType::FixedAmount), Some(cents)) => {
            if cents > 0 {
                Ok(())
            } else {
                Err(CoreError::InvalidInput(
                    "fixed_amount discountValue must be greater than 0 cents".to_owned(),
                ))
            }
        }
        _ => Err(CoreError::InvalidInput(
            "discountType and discountValue must either both be provided or both be null"
                .to_owned(),
        )),
    }
}

/// Applies a structured promo discount to an original amount in minor units (`cents >= 0`).
#[must_use]
pub fn apply_promo_discount_cents(
    original_cents: i64,
    discount_type: Option<PromoDiscountType>,
    discount_value: Option<i64>,
) -> Option<i64> {
    if original_cents < 0 {
        return None;
    }
    match (discount_type, discount_value) {
        (Some(PromoDiscountType::Rate), Some(bps))
            if (MIN_PROMO_DISCOUNT_RATE_BPS..=MAX_PROMO_DISCOUNT_RATE_BPS).contains(&bps) =>
        {
            let rounded = (i128::from(original_cents) * i128::from(bps) + 5_000) / 10_000;
            i64::try_from(rounded.max(0)).ok()
        }
        (Some(PromoDiscountType::FixedAmount), Some(off)) if off > 0 => {
            Some(original_cents.saturating_sub(off).max(0))
        }
        _ => None,
    }
}

/// Generates a concise Chinese discount description from structured `(type, value)` fields.
#[must_use]
pub fn default_promo_discount_label(
    discount_type: PromoDiscountType,
    discount_value: i64,
) -> String {
    match discount_type {
        PromoDiscountType::Rate => {
            let whole = discount_value / 1_000;
            let frac = (discount_value % 1_000).abs();
            if frac == 0 {
                format!("{whole}折")
            } else {
                let raw = format!("{whole}.{frac:03}");
                let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
                format!("{trimmed}折")
            }
        }
        PromoDiscountType::FixedAmount => {
            let clamped = discount_value.max(0);
            format!("立减 ${}.{:02}", clamped / 100, clamped % 100)
        }
    }
}

define_string_enum! {
    /// Server authentication mode.
    pub enum AuthMode {
        Oidc => "oidc",
        DevBypass => "dev_bypass",
    }
}

define_string_enum! {
    /// Supported outbound notification channels.
    pub enum NotificationChannelType {
        Smtp => "smtp",
        Telegram => "telegram",
        Webhook => "webhook",
    }
}

define_string_enum! {
    /// Domain event kinds emitted over `MonitorEventBus` and SSE.
    pub enum MonitorEventKind {
        StockChanged => "stock_changed",
        PriceChanged => "price_changed",
        ProbeFailed => "probe_failed",
        ProbeRecovered => "probe_recovered",
        GroupSynced => "group_synced",
        Heartbeat => "heartbeat",
    }
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// Authenticated administrator user record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRecord {
    pub id: Uuid,
    pub oidc_sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: String,
    pub created_at: DateTime<Utc>,
    pub last_login_at: Option<DateTime<Utc>>,
}

/// Vendor product category / group monitored in batch requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorGroup {
    pub id: Uuid,
    pub vendor_slug: String,
    pub external_gid: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub region_code: String,
    pub china_optimized: bool,
    pub route_types: Vec<RouteType>,
    pub enabled: bool,
    pub poll_interval_secs: i32,
    pub last_hash: Option<String>,
    pub last_probed_at: Option<DateTime<Utc>>,
    pub last_checkpoint_at: Option<DateTime<Utc>>,
    pub consecutive_failures: i32,
    pub last_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Individual monitored VPS plan / product target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTarget {
    pub id: Uuid,
    pub group_id: Uuid,
    pub vendor_slug: String,
    pub external_gid: String,
    pub external_pid: String,
    pub name: String,
    pub specs: Vec<String>,
    pub enabled: bool,
    pub region_code: String,
    pub china_optimized: bool,
    pub route_types: Vec<RouteType>,
    pub custom_tags: Vec<String>,
    pub stock_status: StockStatus,
    pub last_stock_changed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub restock_alert_enabled: bool,
    pub restock_cooldown_secs: i32,
    pub last_restock_alert_at: Option<DateTime<Utc>>,
    pub last_fault_alert_at: Option<DateTime<Utc>>,
    pub consecutive_failures: i32,
    pub price_amount_cents: Option<i64>,
    pub price_currency: String,
    pub billing_cycle: String,
    pub price_display: String,
    pub previous_price_amount_cents: Option<i64>,
    pub lowest_price_amount_cents: Option<i64>,
    pub highest_price_amount_cents: Option<i64>,
    #[serde(default)]
    pub price_alert_enabled: bool,
    pub target_price_cents: Option<i64>,
    pub price_cooldown_secs: i32,
    pub last_price_alert_at: Option<DateTime<Utc>>,
    pub order_url: String,
    pub custom_order_url: Option<String>,
    pub store_url: String,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl MonitorTarget {
    /// Returns `true` when the current observed price equals or beats the historical minimum.
    #[must_use]
    pub fn is_all_time_low(&self) -> bool {
        matches!(
            (self.price_amount_cents, self.lowest_price_amount_cents),
            (Some(cur), Some(low)) if cur <= low
        )
    }

    /// Returns the custom order override if non-empty, otherwise the canonical `order_url`.
    #[must_use]
    pub fn effective_order_url(&self) -> &str {
        self.custom_order_url
            .as_deref()
            .filter(|url| !url.trim().is_empty())
            .unwrap_or(&self.order_url)
    }

    /// Copies user-editable fields (`PATCH /api/v1/targets/:id`) from `user_src` onto `self`
    /// while preserving probe-owned fields (`stock_status`, `price_amount_cents`, `specs`, etc.).
    pub fn apply_user_editable_fields(&mut self, user_src: &Self, include_store_url: bool) {
        self.region_code.clone_from(&user_src.region_code);
        self.china_optimized = user_src.china_optimized;
        self.route_types.clone_from(&user_src.route_types);
        self.custom_tags.clone_from(&user_src.custom_tags);
        self.restock_alert_enabled = user_src.restock_alert_enabled;
        self.price_alert_enabled = user_src.price_alert_enabled;
        self.target_price_cents = user_src.target_price_cents;
        self.custom_order_url.clone_from(&user_src.custom_order_url);
        if include_store_url {
            self.store_url.clone_from(&user_src.store_url);
        }
        self.enabled = user_src.enabled;
        self.restock_cooldown_secs = user_src.restock_cooldown_secs;
        self.price_cooldown_secs = user_src.price_cooldown_secs;
    }
}

/// Append-only historical price observation entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceHistoryEntry {
    pub id: i64,
    pub target_id: Uuid,
    pub price_amount_cents: i64,
    pub price_currency: String,
    pub billing_cycle: String,
    pub price_display: String,
    pub recorded_at: DateTime<Utc>,
}

/// Append-only stock state transition timeline entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StockEvent {
    pub id: i64,
    pub target_id: Uuid,
    pub from_status: StockStatus,
    pub to_status: StockStatus,
    pub reason: Option<String>,
    pub recorded_at: DateTime<Utc>,
}

/// Three-tier promotional code record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoCode {
    pub id: Uuid,
    pub scope_type: PromoScopeType,
    pub vendor_slug: Option<String>,
    pub group_id: Option<Uuid>,
    pub target_id: Option<Uuid>,
    pub code: String,
    pub discount_label: String,
    #[serde(default)]
    pub discount_type: Option<PromoDiscountType>,
    #[serde(default)]
    pub discount_value: Option<i64>,
    pub notes: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl PromoCode {
    /// Returns `true` when the promo is enabled and not expired at `now`.
    #[must_use]
    pub fn is_active_at(&self, now: DateTime<Utc>) -> bool {
        self.enabled && self.expires_at.is_none_or(|exp| exp > now)
    }
}

/// Flattened active promo representation attached to a `TargetView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AggregatedPromo {
    pub id: Uuid,
    pub scope_type: PromoScopeType,
    pub code: String,
    pub discount_label: String,
    #[serde(default)]
    pub discount_type: Option<PromoDiscountType>,
    #[serde(default)]
    pub discount_value: Option<i64>,
    pub notes: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl From<&PromoCode> for AggregatedPromo {
    fn from(promo: &PromoCode) -> Self {
        Self {
            id: promo.id,
            scope_type: promo.scope_type,
            code: promo.code.clone(),
            discount_label: promo.discount_label.clone(),
            discount_type: promo.discount_type,
            discount_value: promo.discount_value,
            notes: promo.notes.clone(),
            expires_at: promo.expires_at,
        }
    }
}

/// Encrypted notification channel record persisted in PostgreSQL.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationSettingsRecord {
    pub id: Uuid,
    pub channel_type: NotificationChannelType,
    pub enabled: bool,
    pub config_encrypted: String,
    pub config_hint: String,
    pub updated_by: Option<Uuid>,
    pub updated_at: DateTime<Utc>,
}

impl fmt::Debug for NotificationSettingsRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NotificationSettingsRecord")
            .field("id", &self.id)
            .field("channel_type", &self.channel_type)
            .field("enabled", &self.enabled)
            .field("config_encrypted", &SECRET_MASK_REDACTED_PLACEHOLDER)
            .field("config_hint", &self.config_hint)
            .field("updated_by", &self.updated_by)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// System and alert dispatch audit trail entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLogEntry {
    pub id: Uuid,
    pub event_type: String,
    pub channel_type: Option<NotificationChannelType>,
    pub vendor_slug: Option<String>,
    pub group_id: Option<Uuid>,
    pub target_id: Option<Uuid>,
    pub actor_sub: Option<String>,
    pub recipient_summary: Option<String>,
    pub status: String,
    pub message: Option<String>,
    pub metadata: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

/// Group discovered from a vendor's catalog page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredGroup {
    pub external_gid: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub inferred_region: String,
    pub inferred_china_optimized: bool,
    pub inferred_route_types: Vec<RouteType>,
}

/// Parsed VPS plan extracted from a vendor group HTML fragment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedProduct {
    pub external_pid: String,
    pub name: String,
    pub specs: Vec<String>,
    pub stock_status: StockStatus,
    pub price_amount_cents: i64,
    pub price_currency: String,
    pub billing_cycle: String,
    pub price_display: String,
    pub order_url: String,
    pub store_url: String,
}

/// Outcome of executing `GroupProbePipeline`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum GroupProbeOutcome {
    Unchanged,
    Updated {
        parsed_count: usize,
        transitions: usize,
    },
    Failed {
        consecutive_failures: i32,
        error: String,
    },
}

/// Raw upstream fetch payload plus decoded UTF-8 SHA-256 digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFetchPayload {
    pub bytes: Bytes,
    pub sha256_hex: String,
    pub fetched_at: DateTime<Utc>,
    pub status_code: u16,
}

/// Query parameters for `GET /api/v1/targets`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetFilterQuery {
    pub vendor_slug: Option<String>,
    pub group_id: Option<Uuid>,
    pub region_code: Option<String>,
    pub route_type: Option<RouteType>,
    pub china_optimized: Option<bool>,
    pub stock_status: Option<StockStatus>,
    pub tag: Option<String>,
    pub q: Option<String>,
}

/// Alias for `TargetFilterQuery` used by hot write-behind queries.
pub type TargetFilter = TargetFilterQuery;

/// API response view combining a target, all-time-low flag, and active promos.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetView {
    #[serde(flatten)]
    pub target: MonitorTarget,
    pub is_all_time_low: bool,
    pub active_promos: Vec<AggregatedPromo>,
}

/// Patch command for updating user-editable target fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTargetCmd {
    pub region_code: Option<String>,
    pub china_optimized: Option<bool>,
    pub route_types: Option<Vec<RouteType>>,
    pub custom_tags: Option<Vec<String>>,
    pub restock_alert_enabled: Option<bool>,
    pub price_alert_enabled: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub target_price_cents: Option<Option<i64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub custom_order_url: Option<Option<String>>,
    pub store_url: Option<String>,
    pub restock_cooldown_secs: Option<i32>,
    pub price_cooldown_secs: Option<i32>,
    pub enabled: Option<bool>,
}

/// Response payload for `GET /api/v1/targets/:id/history`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetHistoryResponse {
    pub target_id: Uuid,
    pub price_history: Vec<PriceHistoryEntry>,
    pub stock_events: Vec<StockEvent>,
}

/// Command to create a new 3-tier promo code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePromoCmd {
    pub scope_type: PromoScopeType,
    pub vendor_slug: Option<String>,
    pub group_id: Option<Uuid>,
    pub target_id: Option<Uuid>,
    pub code: String,
    #[serde(default)]
    pub discount_label: String,
    #[serde(default)]
    pub discount_type: Option<PromoDiscountType>,
    #[serde(default)]
    pub discount_value: Option<i64>,
    pub notes: Option<String>,
    pub expires_at: Option<DateTime<Utc>>,
    pub enabled: bool,
}

/// Patch command to update an existing promo code.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePromoCmd {
    pub code: Option<String>,
    pub discount_label: Option<String>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub discount_type: Option<Option<PromoDiscountType>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub discount_value: Option<Option<i64>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub notes: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub expires_at: Option<Option<DateTime<Utc>>>,
    pub enabled: Option<bool>,
}

/// Public-safe SMTP settings view returned to the UI (never exposes raw password).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpSettingsView {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username_hint: String,
    pub has_password: bool,
    pub from: String,
    pub to: Vec<String>,
    pub use_starttls: bool,
    pub use_tls: bool,
    pub allow_insecure_plain: bool,
    pub updated_at: Option<DateTime<Utc>>,
}

/// Command to update SMTP settings (secret-redacted `Debug`).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSmtpSettingsCmd {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: Option<String>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub use_starttls: Option<bool>,
    pub use_tls: Option<bool>,
    pub allow_insecure_plain: Option<bool>,
}

impl fmt::Debug for UpdateSmtpSettingsCmd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateSmtpSettingsCmd")
            .field("enabled", &self.enabled)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field(
                "password",
                &self
                    .password
                    .as_ref()
                    .map(|_| SECRET_MASK_REDACTED_PLACEHOLDER),
            )
            .field("from", &self.from)
            .field("to", &self.to)
            .field("use_starttls", &self.use_starttls)
            .field("use_tls", &self.use_tls)
            .field("allow_insecure_plain", &self.allow_insecure_plain)
            .finish()
    }
}

/// Optional target recipient override when triggering a test SMTP delivery.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestSmtpCmd {
    pub to: Option<String>,
}

/// Command to upsert an authenticated user record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertUserCmd {
    pub oidc_sub: String,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub role: String,
}

/// Command to upsert a monitor group from discovery or seeding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertGroupCmd {
    pub vendor_slug: String,
    pub external_gid: String,
    pub name: String,
    pub icon_url: Option<String>,
    pub region_code: String,
    pub china_optimized: bool,
    pub route_types: Vec<RouteType>,
    pub poll_interval_secs: i32,
}

/// Command to upsert a monitor target from group parsing or seeding.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertTargetCmd {
    pub group_id: Uuid,
    pub vendor_slug: String,
    pub external_gid: String,
    pub external_pid: String,
    pub name: String,
    pub specs: Vec<String>,
    pub region_code: String,
    pub china_optimized: bool,
    pub route_types: Vec<RouteType>,
    pub order_url: String,
    pub store_url: String,
    #[serde(default)]
    pub restock_cooldown_secs: Option<i32>,
    #[serde(default)]
    pub price_cooldown_secs: Option<i32>,
}

/// Batch heartbeat checkpoint item flushed periodically to PostgreSQL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupHeartbeatUpdate {
    pub group_id: Uuid,
    pub last_probed_at: DateTime<Utc>,
    pub last_checkpoint_at: DateTime<Utc>,
}

/// New append-only price history record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewPriceHistoryEntry {
    pub target_id: Uuid,
    pub price_amount_cents: i64,
    pub price_currency: String,
    pub billing_cycle: String,
    pub price_display: String,
    pub recorded_at: DateTime<Utc>,
}

/// New append-only stock transition record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewStockEvent {
    pub target_id: Uuid,
    pub from_status: StockStatus,
    pub to_status: StockStatus,
    pub reason: Option<String>,
    pub recorded_at: DateTime<Utc>,
}

/// New audit log entry for alert dispatches or admin actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAuditLogEntry {
    pub event_type: String,
    pub channel_type: Option<NotificationChannelType>,
    pub vendor_slug: Option<String>,
    pub group_id: Option<Uuid>,
    pub target_id: Option<Uuid>,
    pub actor_sub: Option<String>,
    pub recipient_summary: Option<String>,
    pub status: String,
    pub message: Option<String>,
    pub metadata: serde_json::Value,
}

/// Dual-format rendered alert notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderedAlert {
    pub subject: String,
    pub text_body: String,
    pub html_body: String,
}

/// Batched hot-path mutations popped from Redis Write-Behind for periodic PG flushing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteBehindBatch {
    pub groups: Vec<MonitorGroup>,
    pub targets: Vec<MonitorTarget>,
    pub stock_events: Vec<NewStockEvent>,
    pub price_history: Vec<NewPriceHistoryEntry>,
    pub audit_logs: Vec<NewAuditLogEntry>,
}

impl WriteBehindBatch {
    /// Returns `true` when the batch contains no groups, targets, events, price entries, or audit logs.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
            && self.targets.is_empty()
            && self.stock_events.is_empty()
            && self.price_history.is_empty()
            && self.audit_logs.is_empty()
    }
}

/// Status record describing the most recent Redis Write-Behind -> PostgreSQL batch flush.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlushStatusRecord {
    pub last_flush_at: Option<DateTime<Utc>>,
    pub last_flush_status: String,
    pub groups_flushed: usize,
    pub targets_flushed: usize,
    pub events_flushed: usize,
    pub price_history_flushed: usize,
    pub audit_logs_flushed: usize,
    pub error_message: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_type_has_all_13_variants_and_roundtrips() {
        assert_eq!(RouteType::all().len(), 13);
        for variant in RouteType::all() {
            let parsed = variant.as_str().parse::<RouteType>().unwrap();
            assert_eq!(parsed, *variant);
        }
    }

    #[test]
    fn monitor_target_helpers_and_secret_redaction_work() {
        let now = Utc::now();
        let target = MonitorTarget {
            id: Uuid::new_v4(),
            group_id: Uuid::new_v4(),
            vendor_slug: "cstserver".to_owned(),
            external_gid: "33".to_owned(),
            external_pid: "356".to_owned(),
            name: "CVM EPYC LACN2 X2".to_owned(),
            specs: vec!["2 vCPU".to_owned()],
            enabled: true,
            region_code: "us-lax".to_owned(),
            china_optimized: true,
            route_types: vec![RouteType::Cn2Gia],
            custom_tags: vec!["priority".to_owned()],
            stock_status: StockStatus::OutOfStock,
            last_stock_changed_at: None,
            restock_alert_enabled: false,
            restock_cooldown_secs: 1800,
            last_restock_alert_at: None,
            last_fault_alert_at: None,
            consecutive_failures: 0,
            price_amount_cents: Some(798),
            price_currency: "USD".to_owned(),
            billing_cycle: "monthly".to_owned(),
            price_display: "$7.98 USD".to_owned(),
            previous_price_amount_cents: None,
            lowest_price_amount_cents: Some(798),
            highest_price_amount_cents: Some(998),
            price_alert_enabled: false,
            target_price_cents: None,
            price_cooldown_secs: 1800,
            last_price_alert_at: None,
            order_url: "https://cstserver.com/cart.php?a=add&pid=356&mode=console".to_owned(),
            custom_order_url: Some("  ".to_owned()),
            store_url: "https://cstserver.com/store.php?c=cloud".to_owned(),
            last_seen_at: Some(now),
            created_at: now,
            updated_at: now,
        };
        assert!(target.is_all_time_low());
        assert_eq!(target.effective_order_url(), target.order_url);

        let record = NotificationSettingsRecord {
            id: Uuid::new_v4(),
            channel_type: NotificationChannelType::Smtp,
            enabled: true,
            config_encrypted: "v1:supersecretciphertext".to_owned(),
            config_hint: "smtp.example.com".to_owned(),
            updated_by: None,
            updated_at: now,
        };
        let debug = format!("{record:?}");
        assert!(!debug.contains("supersecretciphertext"));
        assert!(debug.contains(SECRET_MASK_REDACTED_PLACEHOLDER));
    }

    #[test]
    fn promo_discount_math_validation_and_default_labels_work() {
        assert_eq!(
            apply_promo_discount_cents(498, Some(PromoDiscountType::Rate), Some(4000)),
            Some(199)
        );
        assert_eq!(
            apply_promo_discount_cents(798, Some(PromoDiscountType::Rate), Some(8500)),
            Some(678)
        );
        assert_eq!(
            apply_promo_discount_cents(498, Some(PromoDiscountType::FixedAmount), Some(200)),
            Some(298)
        );
        assert_eq!(
            apply_promo_discount_cents(150, Some(PromoDiscountType::FixedAmount), Some(500)),
            Some(0)
        );
        assert_eq!(apply_promo_discount_cents(498, None, None), None);

        assert_eq!(
            default_promo_discount_label(PromoDiscountType::Rate, 4000),
            "4折"
        );
        assert_eq!(
            default_promo_discount_label(PromoDiscountType::Rate, 8500),
            "8.5折"
        );
        assert_eq!(
            default_promo_discount_label(PromoDiscountType::Rate, 7250),
            "7.25折"
        );
        assert_eq!(
            default_promo_discount_label(PromoDiscountType::FixedAmount, 200),
            "立减 $2.00"
        );

        assert!(validate_promo_discount(None, None).is_ok());
        assert!(validate_promo_discount(Some(PromoDiscountType::Rate), Some(4000)).is_ok());
        assert!(validate_promo_discount(Some(PromoDiscountType::FixedAmount), Some(1)).is_ok());
        assert!(validate_promo_discount(Some(PromoDiscountType::Rate), Some(50)).is_err());
        assert!(validate_promo_discount(Some(PromoDiscountType::Rate), Some(10_000)).is_err());
        assert!(validate_promo_discount(Some(PromoDiscountType::FixedAmount), Some(0)).is_err());
        assert!(validate_promo_discount(Some(PromoDiscountType::Rate), None).is_err());
    }
}
