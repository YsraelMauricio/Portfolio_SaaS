CREATE TABLE IF NOT EXISTS price_change_history (
    id BIGSERIAL PRIMARY KEY,
    changeable_type VARCHAR(255) NOT NULL,
    changeable_id BIGINT NOT NULL,
    old_value NUMERIC(10, 2) NOT NULL,
    new_value NUMERIC(10, 2) NOT NULL,
    reason TEXT,
    admin_id BIGINT NOT NULL REFERENCES users(id),
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS price_change_history_changeable_index
    ON price_change_history(changeable_type, changeable_id);
