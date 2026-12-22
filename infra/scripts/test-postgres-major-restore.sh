#!/usr/bin/env bash
set -euo pipefail

restore_network="portfolio-restore-${RANDOM}-${RANDOM}"
pg16_container="portfolio-restore-pg16-${RANDOM}"
pg19_container="portfolio-restore-pg19-${RANDOM}"
restore_user="portfolio_restore"
restore_password="ci_restore_only"
restore_database="portfolio_restore"
restore_tmp="$(mktemp -d "${TMPDIR:-/tmp}/portfolio-pg-restore.XXXXXX")"

cleanup() {
    docker rm --force "$pg16_container" "$pg19_container" >/dev/null 2>&1 || true
    docker network rm "$restore_network" >/dev/null 2>&1 || true
    rm -rf "$restore_tmp"
}
trap cleanup EXIT

wait_for_postgres() {
    local container_name="$1"
    local attempts=0
    until docker exec "$container_name" pg_isready -U "$restore_user" -d "$restore_database" >/dev/null 2>&1; do
        attempts=$((attempts + 1))
        if (( attempts >= 60 )); then
            docker logs "$container_name" >&2
            echo "PostgreSQL did not become ready: $container_name" >&2
            return 1
        fi
        sleep 2
    done
}

docker network create "$restore_network" >/dev/null
docker run --detach --rm --network "$restore_network" --name "$pg16_container" \
    --env POSTGRES_USER="$restore_user" \
    --env POSTGRES_PASSWORD="$restore_password" \
    --env POSTGRES_DB="$restore_database" \
    postgres:16.16-bookworm >/dev/null
docker run --detach --rm --network "$restore_network" --name "$pg19_container" \
    --env POSTGRES_USER="$restore_user" \
    --env POSTGRES_PASSWORD="$restore_password" \
    --env POSTGRES_DB="$restore_database" \
    postgres:19.0-bookworm >/dev/null

wait_for_postgres "$pg16_container"
wait_for_postgres "$pg19_container"

# This synthetic schema carries the fields whose preservation matters during
# the major-version rehearsal. It is not a backup of the user's live database.
docker exec -i "$pg16_container" psql -v ON_ERROR_STOP=1 -U "$restore_user" -d "$restore_database" <<'SQL'
CREATE TABLE users (
    id BIGINT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    is_test BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE projects (
    id BIGINT PRIMARY KEY,
    is_test BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE media (
    id BIGINT PRIMARY KEY,
    model_type TEXT NOT NULL,
    model_id BIGINT NOT NULL,
    collection_name TEXT NOT NULL,
    file_name TEXT NOT NULL
);
CREATE TABLE contracts (
    id BIGINT PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES projects(id),
    quote_snapshot JSONB NOT NULL,
    status TEXT NOT NULL,
    signed_at TIMESTAMPTZ,
    pdf_media_id BIGINT REFERENCES media(id),
    is_test BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE payments (
    id BIGINT PRIMARY KEY,
    project_id BIGINT NOT NULL REFERENCES projects(id),
    contract_id BIGINT NOT NULL REFERENCES contracts(id),
    proof_media_id BIGINT REFERENCES media(id),
    provider_transaction_id TEXT UNIQUE,
    status TEXT NOT NULL,
    is_test BOOLEAN NOT NULL DEFAULT FALSE
);

INSERT INTO users (id, email, is_test) VALUES
    (1, 'client@example.test', FALSE),
    (2, 'fixture@example.test', TRUE);
INSERT INTO projects (id, is_test) VALUES (10, FALSE), (11, TRUE);
INSERT INTO media (id, model_type, model_id, collection_name, file_name) VALUES
    (100, 'App\Models\Contract', 20, 'signed_contract', 'contract-20.pdf'),
    (101, 'App\Models\Payment', 30, 'payment_proof', 'proof-30.pdf');
INSERT INTO contracts (id, project_id, quote_snapshot, status, signed_at, pdf_media_id, is_test) VALUES
    (20, 10, '{"product_type":"Portfolio site","price_usd":1250.00,"estimated_days_min":20,"modifiers":["multilingual","admin"]}'::JSONB,
     'signed', '2026-12-01T15:30:00Z', 100, FALSE),
    (21, 11, '{"product_type":"Fixture","price_usd":1.00}'::JSONB,
     'draft', NULL, NULL, TRUE);
INSERT INTO payments (id, project_id, contract_id, proof_media_id, provider_transaction_id, status, is_test) VALUES
    (30, 10, 20, 101, 'restore-fixture-transaction', 'confirmed', FALSE),
    (31, 11, 21, NULL, NULL, 'pending', TRUE);
SQL

docker exec "$pg16_container" pg_dump -U "$restore_user" -d "$restore_database" \
    --format=custom --quote-all-identifiers --file=/tmp/portfolio-restore.dump
docker cp "$pg16_container:/tmp/portfolio-restore.dump" "$restore_tmp/portfolio-restore.dump"
docker cp "$restore_tmp/portfolio-restore.dump" "$pg19_container:/tmp/portfolio-restore.dump"
docker exec "$pg19_container" pg_restore -U "$restore_user" -d "$restore_database" \
    --exit-on-error /tmp/portfolio-restore.dump

restored_ok="$(docker exec -i "$pg19_container" psql -XAtq -v ON_ERROR_STOP=1 \
    -U "$restore_user" -d "$restore_database" <<'SQL'
SELECT
    (SELECT count(*) = 2 FROM users)
    AND (SELECT count(*) = 2 FROM projects)
    AND (SELECT count(*) = 2 FROM contracts)
    AND (SELECT count(*) = 2 FROM payments)
    AND (SELECT count(*) = 2 FROM media)
    AND (SELECT count(*) = 6 FROM pg_constraint WHERE conname IN (
        'users_email_key', 'contracts_project_id_fkey', 'contracts_pdf_media_id_fkey',
        'payments_project_id_fkey', 'payments_contract_id_fkey', 'payments_proof_media_id_fkey'
    ))
    AND EXISTS (
        SELECT 1 FROM contracts
        WHERE id = 20 AND status = 'signed' AND signed_at = '2026-12-01T15:30:00Z'::TIMESTAMPTZ
          AND quote_snapshot = '{"product_type":"Portfolio site","price_usd":1250.00,"estimated_days_min":20,"modifiers":["multilingual","admin"]}'::JSONB
          AND is_test = FALSE
    )
    AND (SELECT count(*) = 1 FROM projects WHERE is_test)
    AND (SELECT count(*) = 1 FROM contracts WHERE is_test)
    AND (SELECT count(*) = 1 FROM payments WHERE is_test)
    AND EXISTS (SELECT 1 FROM contracts c JOIN media m ON m.id = c.pdf_media_id
                WHERE c.id = 20 AND m.collection_name = 'signed_contract' AND m.file_name = 'contract-20.pdf')
    AND EXISTS (SELECT 1 FROM payments p JOIN media m ON m.id = p.proof_media_id
                WHERE p.id = 30 AND m.collection_name = 'payment_proof' AND m.file_name = 'proof-30.pdf')
;
SQL
)"

if [[ "$restored_ok" != "t" ]]; then
    echo "Synthetic PostgreSQL 16.16 -> 19.0 restore verification failed (result: $restored_ok)." >&2
    exit 1
fi

echo "Synthetic PostgreSQL 16.16 -> 19.0 restore passed: counts, constraints, signed quote snapshot, is_test flags, and media references preserved."
