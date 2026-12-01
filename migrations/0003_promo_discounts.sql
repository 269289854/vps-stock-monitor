-- 0003_promo_discounts.sql
-- Add optional structured numeric discount fields to promo_codes:
--   discount_type: 'rate' (basis points 100..=9900 representing 0.1折..9.9折)
--                  or 'fixed_amount' (cents > 0)
-- Existing text-only promos remain NULL, NULL for full backward compatibility.

ALTER TABLE promo_codes
    ADD COLUMN IF NOT EXISTS discount_type TEXT,
    ADD COLUMN IF NOT EXISTS discount_value BIGINT;

ALTER TABLE promo_codes
    DROP CONSTRAINT IF EXISTS chk_promo_codes_discount;

ALTER TABLE promo_codes
    ADD CONSTRAINT chk_promo_codes_discount CHECK (
        (discount_type IS NULL AND discount_value IS NULL)
        OR (discount_type = 'rate' AND discount_value IS NOT NULL AND discount_value BETWEEN 100 AND 9900)
        OR (discount_type = 'fixed_amount' AND discount_value IS NOT NULL AND discount_value > 0)
    );
