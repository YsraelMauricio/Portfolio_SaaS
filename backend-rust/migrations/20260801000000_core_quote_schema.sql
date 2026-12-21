-- Core PostgreSQL parity for user identity and the quote engine.
-- This migration is additive/idempotent so it can run on an empty database or
-- beside the existing Laravel schema without dropping data or media references.

CREATE TABLE IF NOT EXISTS users (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    email VARCHAR(255) NOT NULL UNIQUE,
    email_verified_at TIMESTAMP,
    password VARCHAR(255),
    remember_token VARCHAR(100),
    avatar_media_id BIGINT,
    preferred_locale VARCHAR(5) NOT NULL DEFAULT 'en',
    two_factor_secret TEXT,
    two_factor_enabled BOOLEAN NOT NULL DEFAULT FALSE,
    deleted_at TIMESTAMP,
    anonymized_at TIMESTAMP,
    exit_survey_reason TEXT,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);

-- Laravel creates the users table before adding the fields below. Keep these
-- ALTERs safe for a fresh install and for an existing application database.
ALTER TABLE users ALTER COLUMN password DROP NOT NULL;
ALTER TABLE users ADD COLUMN IF NOT EXISTS avatar_media_id BIGINT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS preferred_locale VARCHAR(5) NOT NULL DEFAULT 'en';
ALTER TABLE users ADD COLUMN IF NOT EXISTS two_factor_secret TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS two_factor_enabled BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE users ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMP;
ALTER TABLE users ADD COLUMN IF NOT EXISTS anonymized_at TIMESTAMP;
ALTER TABLE users ADD COLUMN IF NOT EXISTS exit_survey_reason TEXT;

CREATE TABLE IF NOT EXISTS service_categories (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    slug VARCHAR(255) NOT NULL UNIQUE,
    bolivia_only BOOLEAN NOT NULL DEFAULT FALSE,
    sort_order INTEGER NOT NULL,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS product_types (
    id BIGSERIAL PRIMARY KEY,
    service_category_id BIGINT NOT NULL REFERENCES service_categories(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    slug VARCHAR(255) NOT NULL UNIQUE,
    base_price_usd NUMERIC(10,2) NOT NULL,
    base_days_min INTEGER NOT NULL,
    base_days_max INTEGER NOT NULL,
    is_floor_not_ceiling BOOLEAN NOT NULL DEFAULT FALSE,
    sort_order INTEGER NOT NULL,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS product_types_category_active_order_index
    ON product_types(service_category_id, active, sort_order);

CREATE TABLE IF NOT EXISTS modifier_groups (
    id BIGSERIAL PRIMARY KEY,
    product_type_id BIGINT REFERENCES product_types(id) ON DELETE SET NULL,
    name VARCHAR(255) NOT NULL,
    allows_multiple BOOLEAN NOT NULL,
    sort_order INTEGER NOT NULL,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS modifier_groups_product_type_order_index
    ON modifier_groups(product_type_id, sort_order);

CREATE TABLE IF NOT EXISTS modifiers (
    id BIGSERIAL PRIMARY KEY,
    modifier_group_id BIGINT NOT NULL REFERENCES modifier_groups(id) ON DELETE CASCADE,
    name VARCHAR(255) NOT NULL,
    price_impact_usd NUMERIC(10,2) NOT NULL,
    time_impact_days INTEGER NOT NULL,
    impact_type VARCHAR(255) NOT NULL CHECK (impact_type IN ('additive', 'multiplier')),
    sort_order INTEGER NOT NULL,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS modifiers_group_active_order_index
    ON modifiers(modifier_group_id, active, sort_order);

CREATE TABLE IF NOT EXISTS quotes (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT REFERENCES users(id) ON DELETE SET NULL,
    product_type_id BIGINT NOT NULL REFERENCES product_types(id),
    estimated_price_min NUMERIC(10,2) NOT NULL,
    estimated_price_max NUMERIC(10,2) NOT NULL,
    estimated_days_min INTEGER NOT NULL,
    estimated_days_max INTEGER NOT NULL,
    currency VARCHAR(3) NOT NULL DEFAULT 'USD',
    status VARCHAR(255) NOT NULL CHECK (status IN ('saved', 'sent_as_lead')),
    is_test BOOLEAN NOT NULL DEFAULT FALSE,
    locale VARCHAR(5) NOT NULL,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS quotes_is_test_index ON quotes(is_test);
CREATE INDEX IF NOT EXISTS quotes_user_created_index ON quotes(user_id, created_at DESC);

CREATE TABLE IF NOT EXISTS quote_modifiers (
    id BIGSERIAL PRIMARY KEY,
    quote_id BIGINT NOT NULL REFERENCES quotes(id) ON DELETE CASCADE,
    modifier_id BIGINT NOT NULL REFERENCES modifiers(id) ON DELETE CASCADE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS quote_modifiers_quote_modifier_index
    ON quote_modifiers(quote_id, modifier_id);

CREATE TABLE IF NOT EXISTS settings (
    key VARCHAR(255) PRIMARY KEY,
    value TEXT NOT NULL,
    updated_at TIMESTAMP
);
