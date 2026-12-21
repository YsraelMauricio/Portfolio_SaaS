-- Browser sessions store hashes only. The Laravel `sessions` table remains
-- untouched so its old rows can be retained for rollback/audit.
CREATE INDEX IF NOT EXISTS users_lower_email_index ON users (lower(email));
CREATE TABLE IF NOT EXISTS browser_sessions (
    token_hash BYTEA PRIMARY KEY CHECK (octet_length(token_hash) = 32),
    csrf_hash BYTEA NOT NULL CHECK (octet_length(csrf_hash) = 32),
    user_id BIGINT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    expires_at TIMESTAMP NOT NULL,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    last_used_at TIMESTAMP NOT NULL DEFAULT now()
);
CREATE INDEX IF NOT EXISTS browser_sessions_expiry_index ON browser_sessions(expires_at);
CREATE INDEX IF NOT EXISTS browser_sessions_user_expiry_index
    ON browser_sessions(user_id, expires_at DESC);

-- These names and columns match Spatie Permission's Laravel schema so existing
-- assignments remain readable after cutover. No existing role rows are removed.
CREATE TABLE IF NOT EXISTS roles (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    guard_name VARCHAR(255) NOT NULL,
    created_at TIMESTAMP,
    updated_at TIMESTAMP,
    UNIQUE (name, guard_name)
);
CREATE TABLE IF NOT EXISTS permissions (
    id BIGSERIAL PRIMARY KEY,
    name VARCHAR(255) NOT NULL,
    guard_name VARCHAR(255) NOT NULL,
    created_at TIMESTAMP,
    updated_at TIMESTAMP,
    UNIQUE (name, guard_name)
);
CREATE TABLE IF NOT EXISTS model_has_roles (
    role_id BIGINT NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    model_type VARCHAR(255) NOT NULL,
    model_id BIGINT NOT NULL,
    PRIMARY KEY (role_id, model_id, model_type)
);
CREATE INDEX IF NOT EXISTS model_has_roles_model_index
    ON model_has_roles(model_id, model_type);
CREATE TABLE IF NOT EXISTS model_has_permissions (
    permission_id BIGINT NOT NULL REFERENCES permissions(id) ON DELETE CASCADE,
    model_type VARCHAR(255) NOT NULL,
    model_id BIGINT NOT NULL,
    PRIMARY KEY (permission_id, model_id, model_type)
);
CREATE INDEX IF NOT EXISTS model_has_permissions_model_index
    ON model_has_permissions(model_id, model_type);
CREATE TABLE IF NOT EXISTS role_has_permissions (
    permission_id BIGINT NOT NULL REFERENCES permissions(id) ON DELETE CASCADE,
    role_id BIGINT NOT NULL REFERENCES roles(id) ON DELETE CASCADE,
    PRIMARY KEY (permission_id, role_id)
);

INSERT INTO roles (name, guard_name)
SELECT role.name, 'web'
FROM (VALUES ('client'), ('admin')) AS role(name)
WHERE NOT EXISTS (
    SELECT 1 FROM roles existing WHERE existing.name = role.name AND existing.guard_name = 'web'
);
