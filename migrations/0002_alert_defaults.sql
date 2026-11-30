-- Set both restock and price-drop email alerts to OFF by default
-- and backfill existing rows so alerts are strictly opt-in from the UI.

ALTER TABLE monitor_targets
    ADD COLUMN IF NOT EXISTS restock_alert_enabled BOOLEAN NOT NULL DEFAULT FALSE;

ALTER TABLE monitor_targets
    ALTER COLUMN price_alert_enabled SET DEFAULT FALSE;

UPDATE monitor_targets
    SET restock_alert_enabled = FALSE,
        price_alert_enabled = FALSE;
