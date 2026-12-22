CREATE TABLE IF NOT EXISTS portfolio_projects (
    id BIGSERIAL PRIMARY KEY,
    slug VARCHAR(255) NOT NULL UNIQUE,
    featured_image_media_id BIGINT,
    technologies JSONB NOT NULL DEFAULT '[]'::JSONB,
    demo_url VARCHAR(2048),
    repo_url VARCHAR(2048),
    is_this_platform BOOLEAN NOT NULL DEFAULT FALSE,
    sort_order INTEGER NOT NULL DEFAULT 0,
    deleted_at TIMESTAMP,
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now(),
    CONSTRAINT portfolio_projects_technologies_array
        CHECK (jsonb_typeof(technologies) = 'array')
);

ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS featured_image_media_id BIGINT;
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS technologies JSONB NOT NULL DEFAULT '[]'::JSONB;
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS demo_url VARCHAR(2048);
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS repo_url VARCHAR(2048);
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS is_this_platform BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS sort_order INTEGER NOT NULL DEFAULT 0;
ALTER TABLE portfolio_projects ADD COLUMN IF NOT EXISTS deleted_at TIMESTAMP;
ALTER TABLE portfolio_projects ALTER COLUMN demo_url TYPE VARCHAR(2048);
ALTER TABLE portfolio_projects ALTER COLUMN repo_url TYPE VARCHAR(2048);
CREATE INDEX IF NOT EXISTS portfolio_projects_sort_order_index
    ON portfolio_projects(sort_order, id) WHERE deleted_at IS NULL;

CREATE TABLE IF NOT EXISTS portfolio_project_translations (
    id BIGSERIAL PRIMARY KEY,
    portfolio_project_id BIGINT NOT NULL REFERENCES portfolio_projects(id) ON DELETE CASCADE,
    locale VARCHAR(5) NOT NULL,
    title VARCHAR(255) NOT NULL,
    description TEXT NOT NULL,
    key_result VARCHAR(255),
    created_at TIMESTAMP NOT NULL DEFAULT now(),
    updated_at TIMESTAMP NOT NULL DEFAULT now(),
    UNIQUE (portfolio_project_id, locale)
);
