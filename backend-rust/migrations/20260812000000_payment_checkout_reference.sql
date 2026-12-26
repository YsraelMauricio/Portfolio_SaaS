ALTER TABLE payments ADD COLUMN IF NOT EXISTS provider_checkout_id VARCHAR(255);

CREATE UNIQUE INDEX IF NOT EXISTS payments_provider_checkout_id_unique
    ON payments(provider_checkout_id)
    WHERE provider_checkout_id IS NOT NULL;
