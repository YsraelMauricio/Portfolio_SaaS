-- Provider transaction identifiers are only unique within their provider.
-- Preserve existing rows while permitting two providers to use the same ID.
ALTER TABLE payments
    DROP CONSTRAINT IF EXISTS payments_provider_transaction_id_key;
ALTER TABLE payments
    DROP CONSTRAINT IF EXISTS payments_provider_transaction_id_unique;
DROP INDEX IF EXISTS payments_provider_transaction_id_unique;

CREATE UNIQUE INDEX IF NOT EXISTS payments_method_provider_transaction_id_unique
    ON payments(method, provider_transaction_id)
    WHERE provider_transaction_id IS NOT NULL;
