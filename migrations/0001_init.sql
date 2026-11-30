-- Initial 8-table PostgreSQL 18.4 schema for vps-stock-monitor
-- All monetary amounts stored as BIGINT integer cents (never floating point).

-- 1. Users (OIDC / DevBypass admin identities)
CREATE TABLE IF NOT EXISTS users (
    id UUID PRIMARY KEY,
    oidc_sub TEXT NOT NULL UNIQUE,
    email TEXT,
    display_name TEXT,
    role TEXT NOT NULL DEFAULT 'admin',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_login_at TIMESTAMPTZ
);

-- 2. Monitor Groups (vendor-level product categories / gids)
CREATE TABLE IF NOT EXISTS monitor_groups (
    id UUID PRIMARY KEY,
    vendor_slug TEXT NOT NULL,
    external_gid TEXT NOT NULL,
    name TEXT NOT NULL,
    icon_url TEXT,
    region_code TEXT NOT NULL DEFAULT 'unknown',
    china_optimized BOOLEAN NOT NULL DEFAULT FALSE,
    route_types TEXT[] NOT NULL DEFAULT '{}',
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    poll_interval_secs INT NOT NULL DEFAULT 60 CHECK (poll_interval_secs > 0),
    last_hash TEXT,
    last_probed_at TIMESTAMPTZ,
    last_checkpoint_at TIMESTAMPTZ,
    consecutive_failures INT NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_monitor_groups_vendor_gid UNIQUE (vendor_slug, external_gid)
);

CREATE INDEX IF NOT EXISTS idx_monitor_groups_enabled_probed
    ON monitor_groups (enabled, last_probed_at);

CREATE INDEX IF NOT EXISTS idx_monitor_groups_route_types_gin
    ON monitor_groups USING GIN (route_types);

-- 3. Monitor Targets (individual VPS plans / pids)
CREATE TABLE IF NOT EXISTS monitor_targets (
    id UUID PRIMARY KEY,
    group_id UUID NOT NULL REFERENCES monitor_groups(id) ON DELETE CASCADE,
    vendor_slug TEXT NOT NULL,
    external_gid TEXT NOT NULL,
    external_pid TEXT NOT NULL,
    name TEXT NOT NULL,
    specs JSONB NOT NULL DEFAULT '[]'::jsonb,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,

    -- Multi-dimensional classification
    region_code TEXT NOT NULL DEFAULT 'unknown',
    china_optimized BOOLEAN NOT NULL DEFAULT FALSE,
    route_types TEXT[] NOT NULL DEFAULT '{}',
    custom_tags TEXT[] NOT NULL DEFAULT '{}',

    -- Stock state & cooldowns
    stock_status TEXT NOT NULL DEFAULT 'unknown'
        CHECK (stock_status IN ('unknown', 'in_stock', 'out_of_stock')),
    last_stock_changed_at TIMESTAMPTZ,
    restock_cooldown_secs INT NOT NULL DEFAULT 1800 CHECK (restock_cooldown_secs >= 0),
    last_restock_alert_at TIMESTAMPTZ,
    last_fault_alert_at TIMESTAMPTZ,
    consecutive_failures INT NOT NULL DEFAULT 0 CHECK (consecutive_failures >= 0),

    -- Price tracking (integer cents)
    price_amount_cents BIGINT CHECK (price_amount_cents IS NULL OR price_amount_cents >= 0),
    price_currency TEXT NOT NULL DEFAULT 'USD',
    billing_cycle TEXT NOT NULL DEFAULT 'monthly',
    price_display TEXT NOT NULL DEFAULT '',
    previous_price_amount_cents BIGINT CHECK (previous_price_amount_cents IS NULL OR previous_price_amount_cents >= 0),
    lowest_price_amount_cents BIGINT CHECK (lowest_price_amount_cents IS NULL OR lowest_price_amount_cents >= 0),
    highest_price_amount_cents BIGINT CHECK (highest_price_amount_cents IS NULL OR highest_price_amount_cents >= 0),
    price_alert_enabled BOOLEAN NOT NULL DEFAULT TRUE,
    target_price_cents BIGINT CHECK (target_price_cents IS NULL OR target_price_cents >= 0),
    price_cooldown_secs INT NOT NULL DEFAULT 1800 CHECK (price_cooldown_secs >= 0),
    last_price_alert_at TIMESTAMPTZ,

    -- Validated HTTP/HTTPS links
    order_url TEXT NOT NULL,
    custom_order_url TEXT,
    store_url TEXT NOT NULL,

    last_seen_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_monitor_targets_vendor_pid UNIQUE (vendor_slug, external_pid)
);

CREATE INDEX IF NOT EXISTS idx_monitor_targets_group_id
    ON monitor_targets (group_id);

CREATE INDEX IF NOT EXISTS idx_monitor_targets_route_types_gin
    ON monitor_targets USING GIN (route_types);

CREATE INDEX IF NOT EXISTS idx_monitor_targets_custom_tags_gin
    ON monitor_targets USING GIN (custom_tags);

CREATE INDEX IF NOT EXISTS idx_monitor_targets_filters
    ON monitor_targets (vendor_slug, region_code, china_optimized, stock_status, enabled);

-- 4. Price History (append-only price change ledger)
CREATE TABLE IF NOT EXISTS price_history (
    id BIGSERIAL PRIMARY KEY,
    target_id UUID NOT NULL REFERENCES monitor_targets(id) ON DELETE CASCADE,
    price_amount_cents BIGINT NOT NULL CHECK (price_amount_cents >= 0),
    price_currency TEXT NOT NULL,
    billing_cycle TEXT NOT NULL,
    price_display TEXT NOT NULL,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_price_history_target_recorded
    ON price_history (target_id, recorded_at DESC);

-- 5. Stock Events (append-only stock transition timeline)
CREATE TABLE IF NOT EXISTS stock_events (
    id BIGSERIAL PRIMARY KEY,
    target_id UUID NOT NULL REFERENCES monitor_targets(id) ON DELETE CASCADE,
    from_status TEXT NOT NULL CHECK (from_status IN ('unknown', 'in_stock', 'out_of_stock')),
    to_status TEXT NOT NULL CHECK (to_status IN ('unknown', 'in_stock', 'out_of_stock')),
    reason TEXT,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_stock_events_target_recorded
    ON stock_events (target_id, recorded_at DESC);

-- 6. Promo Codes (3-tier scopes: vendor, group, target)
CREATE TABLE IF NOT EXISTS promo_codes (
    id UUID PRIMARY KEY,
    scope_type TEXT NOT NULL CHECK (scope_type IN ('vendor', 'group', 'target')),
    vendor_slug TEXT,
    group_id UUID REFERENCES monitor_groups(id) ON DELETE CASCADE,
    target_id UUID REFERENCES monitor_targets(id) ON DELETE CASCADE,
    code TEXT NOT NULL CHECK (length(btrim(code)) > 0),
    discount_label TEXT NOT NULL,
    notes TEXT,
    expires_at TIMESTAMPTZ,
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_promo_codes_scope_ref CHECK (
        (scope_type = 'vendor' AND vendor_slug IS NOT NULL AND length(btrim(vendor_slug)) > 0 AND group_id IS NULL AND target_id IS NULL)
        OR (scope_type = 'group' AND group_id IS NOT NULL AND target_id IS NULL)
        OR (scope_type = 'target' AND target_id IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_promo_codes_scope_enabled
    ON promo_codes (scope_type, vendor_slug, enabled, expires_at);

CREATE INDEX IF NOT EXISTS idx_promo_codes_group_id
    ON promo_codes (group_id)
    WHERE group_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_promo_codes_target_id
    ON promo_codes (target_id)
    WHERE target_id IS NOT NULL;

-- 7. Notification Settings (AES-256-GCM encrypted channel configs)
CREATE TABLE IF NOT EXISTS notification_settings (
    id UUID PRIMARY KEY,
    channel_type TEXT NOT NULL UNIQUE CHECK (channel_type IN ('smtp', 'telegram', 'webhook')),
    enabled BOOLEAN NOT NULL DEFAULT TRUE,
    config_encrypted TEXT NOT NULL,
    config_hint TEXT NOT NULL DEFAULT '',
    updated_by UUID REFERENCES users(id) ON DELETE SET NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- 8. Audit Logs (alert dispatches & administrative/system audit trail)
CREATE TABLE IF NOT EXISTS audit_logs (
    id UUID PRIMARY KEY,
    event_type TEXT NOT NULL,
    channel_type TEXT,
    vendor_slug TEXT,
    group_id UUID REFERENCES monitor_groups(id) ON DELETE SET NULL,
    target_id UUID REFERENCES monitor_targets(id) ON DELETE SET NULL,
    actor_sub TEXT,
    recipient_summary TEXT,
    status TEXT NOT NULL,
    message TEXT,
    metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_audit_logs_created_desc
    ON audit_logs (created_at DESC);

CREATE INDEX IF NOT EXISTS idx_audit_logs_target_created
    ON audit_logs (target_id, created_at DESC)
    WHERE target_id IS NOT NULL;
