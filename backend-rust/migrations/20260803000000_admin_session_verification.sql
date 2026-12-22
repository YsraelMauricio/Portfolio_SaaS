ALTER TABLE browser_sessions
    ADD COLUMN IF NOT EXISTS two_factor_verified_at TIMESTAMP;
CREATE INDEX IF NOT EXISTS browser_sessions_two_factor_index
    ON browser_sessions(user_id, two_factor_verified_at);
