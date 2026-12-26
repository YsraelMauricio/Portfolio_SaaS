CREATE TABLE IF NOT EXISTS admin_dashboard_metric_snapshots (
    snapshot_key VARCHAR(50) PRIMARY KEY,
    payload JSONB NOT NULL,
    generated_at TIMESTAMP NOT NULL DEFAULT now()
);
