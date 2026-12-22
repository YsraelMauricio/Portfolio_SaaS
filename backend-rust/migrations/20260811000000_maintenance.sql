CREATE TABLE IF NOT EXISTS maintenance_plans (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    description TEXT NOT NULL,
    monthly_price_usd NUMERIC(10, 2) NOT NULL,
    annual_price_usd NUMERIC(10, 2) NOT NULL,
    included_hours_month INTEGER NOT NULL,
    response_time_hours INTEGER NOT NULL,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now(),
    CONSTRAINT maintenance_plans_monthly_price_nonnegative CHECK (monthly_price_usd >= 0),
    CONSTRAINT maintenance_plans_annual_price_nonnegative CHECK (annual_price_usd >= 0),
    CONSTRAINT maintenance_plans_hours_nonnegative CHECK (included_hours_month >= 0),
    CONSTRAINT maintenance_plans_response_hours_nonnegative CHECK (response_time_hours >= 0)
);

CREATE TABLE IF NOT EXISTS maintenance_subscriptions (
    id BIGSERIAL PRIMARY KEY,
    user_id BIGINT NOT NULL REFERENCES users(id),
    plan_id BIGINT NOT NULL REFERENCES maintenance_plans(id),
    status VARCHAR(255) NOT NULL,
    billing_cycle VARCHAR(255) NOT NULL,
    start_date DATE NOT NULL,
    next_billing_date DATE NOT NULL,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now(),
    CONSTRAINT maintenance_subscriptions_status_valid
        CHECK (status IN ('active', 'paused', 'cancelled')),
    CONSTRAINT maintenance_subscriptions_billing_cycle_valid
        CHECK (billing_cycle IN ('monthly', 'annual'))
);

CREATE INDEX IF NOT EXISTS maintenance_subscriptions_user_status_index
    ON maintenance_subscriptions(user_id, status, created_at DESC);
