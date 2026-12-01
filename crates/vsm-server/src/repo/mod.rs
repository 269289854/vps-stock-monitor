//! Repository trait bundle, shared validation helpers, PostgreSQL store,
//! in-memory test store, and CSTServer catalog seeder.

pub mod in_memory;
pub mod pg;
pub mod seed;

use std::sync::Arc;

use vsm_core::domain::{
    default_promo_discount_label, validate_promo_discount, CreatePromoCmd, PromoScopeType,
    UpdatePromoCmd, UpdateTargetCmd,
};
use vsm_core::error::CoreError;
use vsm_core::traits::{
    AuditLogRepository, GroupRepository, PriceHistoryRepository, PromoRepository,
    SettingsRepository, StockEventRepository, TargetRepository, UserRepository,
};
use vsm_core::url_guard::validate_http_url;

/// Shared bundle of all 8 domain repositories.
#[derive(Clone)]
pub struct Repositories {
    pub groups: Arc<dyn GroupRepository>,
    pub targets: Arc<dyn TargetRepository>,
    pub price_history: Arc<dyn PriceHistoryRepository>,
    pub stock_events: Arc<dyn StockEventRepository>,
    pub promos: Arc<dyn PromoRepository>,
    pub settings: Arc<dyn SettingsRepository>,
    pub audit_logs: Arc<dyn AuditLogRepository>,
    pub users: Arc<dyn UserRepository>,
}

/// Normalizes a list of custom tags by trimming, removing empties, and deduplicating
/// while preserving insertion order.
#[must_use]
pub fn normalize_custom_tags(tags: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(tags.len());
    for tag in tags {
        let trimmed = tag.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

/// Validates and normalizes an `UpdateTargetCmd` before persistence.
pub fn validate_update_target_cmd(cmd: &UpdateTargetCmd) -> Result<UpdateTargetCmd, CoreError> {
    let mut normalized = cmd.clone();

    if let Some(ref region) = normalized.region_code {
        let trimmed = region.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidInput(
                "regionCode cannot be empty".to_owned(),
            ));
        }
        normalized.region_code = Some(trimmed.to_owned());
    }

    if let Some(ref tags) = normalized.custom_tags {
        normalized.custom_tags = Some(normalize_custom_tags(tags));
    }

    if let Some(Some(cents)) = normalized.target_price_cents {
        if cents < 0 {
            return Err(CoreError::InvalidInput(
                "targetPriceCents must be non-negative".to_owned(),
            ));
        }
    }

    if let Some(Some(ref raw_url)) = normalized.custom_order_url {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            normalized.custom_order_url = Some(None);
        } else {
            let validated = validate_http_url(trimmed)?;
            normalized.custom_order_url = Some(Some(validated));
        }
    }

    if let Some(ref raw_store_url) = normalized.store_url {
        let validated = validate_http_url(raw_store_url)?;
        normalized.store_url = Some(validated);
    }

    if let Some(cooldown) = normalized.restock_cooldown_secs {
        if cooldown < 0 {
            return Err(CoreError::InvalidInput(
                "restockCooldownSecs must be non-negative".to_owned(),
            ));
        }
    }

    if let Some(cooldown) = normalized.price_cooldown_secs {
        if cooldown < 0 {
            return Err(CoreError::InvalidInput(
                "priceCooldownSecs must be non-negative".to_owned(),
            ));
        }
    }

    Ok(normalized)
}

/// Validates and normalizes a `CreatePromoCmd` enforcing the 3-tier scope contract.
pub fn validate_create_promo_cmd(cmd: &CreatePromoCmd) -> Result<CreatePromoCmd, CoreError> {
    let mut normalized = cmd.clone();
    normalized.code = normalized.code.trim().to_owned();
    if normalized.code.is_empty() {
        return Err(CoreError::InvalidInput(
            "promo code cannot be empty".to_owned(),
        ));
    }

    validate_promo_discount(normalized.discount_type, normalized.discount_value)?;

    normalized.discount_label = normalized.discount_label.trim().to_owned();
    if normalized.discount_label.is_empty() {
        if let (Some(dt), Some(dv)) = (normalized.discount_type, normalized.discount_value) {
            normalized.discount_label = default_promo_discount_label(dt, dv);
        } else {
            return Err(CoreError::InvalidInput(
                "discountLabel cannot be empty".to_owned(),
            ));
        }
    }

    normalized.vendor_slug = normalized
        .vendor_slug
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    normalized.notes = normalized
        .notes
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    match normalized.scope_type {
        PromoScopeType::Vendor => {
            if normalized.vendor_slug.is_none() {
                return Err(CoreError::InvalidInput(
                    "vendor promo requires non-empty vendorSlug".to_owned(),
                ));
            }
            if normalized.group_id.is_some() || normalized.target_id.is_some() {
                return Err(CoreError::InvalidInput(
                    "vendor promo must not specify groupId or targetId".to_owned(),
                ));
            }
        }
        PromoScopeType::Group => {
            if normalized.group_id.is_none() {
                return Err(CoreError::InvalidInput(
                    "group promo requires groupId".to_owned(),
                ));
            }
            if normalized.target_id.is_some() {
                return Err(CoreError::InvalidInput(
                    "group promo must not specify targetId".to_owned(),
                ));
            }
        }
        PromoScopeType::Target => {
            if normalized.target_id.is_none() {
                return Err(CoreError::InvalidInput(
                    "target promo requires targetId".to_owned(),
                ));
            }
        }
    }

    Ok(normalized)
}

/// Validates and normalizes an `UpdatePromoCmd`.
pub fn validate_update_promo_cmd(cmd: &UpdatePromoCmd) -> Result<UpdatePromoCmd, CoreError> {
    let mut normalized = cmd.clone();

    if let Some(ref code) = normalized.code {
        let trimmed = code.trim();
        if trimmed.is_empty() {
            return Err(CoreError::InvalidInput(
                "promo code cannot be empty".to_owned(),
            ));
        }
        normalized.code = Some(trimmed.to_owned());
    }

    if normalized.discount_type.is_some() != normalized.discount_value.is_some() {
        return Err(CoreError::InvalidInput(
            "discountType and discountValue must be updated together".to_owned(),
        ));
    }
    if let (Some(dt), Some(dv)) = (normalized.discount_type, normalized.discount_value) {
        validate_promo_discount(dt, dv)?;
    }

    if let Some(ref label) = normalized.discount_label {
        let trimmed = label.trim();
        if trimmed.is_empty() {
            if let (Some(Some(dt)), Some(Some(dv))) =
                (normalized.discount_type, normalized.discount_value)
            {
                normalized.discount_label = Some(default_promo_discount_label(dt, dv));
            } else {
                return Err(CoreError::InvalidInput(
                    "discountLabel cannot be empty".to_owned(),
                ));
            }
        } else {
            normalized.discount_label = Some(trimmed.to_owned());
        }
    }

    if let Some(Some(ref notes)) = normalized.notes {
        let trimmed = notes.trim();
        if trimmed.is_empty() {
            normalized.notes = Some(None);
        } else {
            normalized.notes = Some(Some(trimmed.to_owned()));
        }
    }

    Ok(normalized)
}
