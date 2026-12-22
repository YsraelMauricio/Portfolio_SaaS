-- Quotes keep the exact product and modifier labels used when their estimates
-- were saved. Existing rows remain readable and are handled by a legacy
-- fallback in the contract snapshot builder.
ALTER TABLE quotes ADD COLUMN IF NOT EXISTS quote_snapshot JSONB;

-- Preserve the Laravel-compatible database notification shape so the Rust
-- API can create durable in-app notifications without replacing old records.
CREATE TABLE IF NOT EXISTS notifications (
    id UUID PRIMARY KEY,
    type VARCHAR(255) NOT NULL,
    notifiable_type VARCHAR(255) NOT NULL,
    notifiable_id BIGINT NOT NULL,
    data TEXT NOT NULL,
    read_at TIMESTAMP,
    created_at TIMESTAMP,
    updated_at TIMESTAMP
);

CREATE INDEX IF NOT EXISTS notifications_notifiable_created_index
    ON notifications(notifiable_type, notifiable_id, created_at DESC);
