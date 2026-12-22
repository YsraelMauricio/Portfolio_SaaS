CREATE TABLE IF NOT EXISTS projects (
    id BIGSERIAL PRIMARY KEY,
    quote_id BIGINT REFERENCES quotes(id) ON DELETE SET NULL,
    user_id BIGINT NOT NULL REFERENCES users(id),
    status VARCHAR(255) NOT NULL,
    actual_start_date DATE,
    confirmed_delivery_date DATE,
    actual_delivery_date DATE,
    paused_days INTEGER NOT NULL DEFAULT 0,
    scope_changed BOOLEAN NOT NULL DEFAULT FALSE,
    is_test BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS projects_is_test_index ON projects(is_test);
CREATE INDEX IF NOT EXISTS projects_status_index ON projects(status);

CREATE TABLE IF NOT EXISTS contracts (
    id BIGSERIAL PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES projects(id),
    quote_snapshot JSONB NOT NULL,
    status VARCHAR(255) NOT NULL,
    documenso_document_id VARCHAR(255),
    generated_at TIMESTAMP,
    approved_by_admin_at TIMESTAMP,
    sent_at TIMESTAMP,
    signed_at TIMESTAMP,
    cancelled_at TIMESTAMP,
    pdf_media_id BIGINT,
    is_test BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS contracts_is_test_index ON contracts(is_test);
CREATE INDEX IF NOT EXISTS contracts_project_status_signed_index
    ON contracts(project_id, status, signed_at DESC);

CREATE TABLE IF NOT EXISTS payments (
    id BIGSERIAL PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES projects(id),
    contract_id BIGINT REFERENCES contracts(id) ON DELETE SET NULL,
    amount_usd NUMERIC(10, 2) NOT NULL,
    method VARCHAR(255) NOT NULL,
    local_currency VARCHAR(3),
    amount_local NUMERIC(10, 2),
    exchange_rate_used NUMERIC(10, 4),
    exchange_rate_overridden_by_admin_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
    provider_transaction_id VARCHAR(255) UNIQUE,
    webhook_signature_verified BOOLEAN NOT NULL DEFAULT FALSE,
    status VARCHAR(255) NOT NULL,
    proof_media_id BIGINT,
    confirmed_by_admin_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
    paid_at TIMESTAMP,
    is_test BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS payments_is_test_index ON payments(is_test);
CREATE INDEX IF NOT EXISTS payments_status_created_index ON payments(status, created_at DESC);
