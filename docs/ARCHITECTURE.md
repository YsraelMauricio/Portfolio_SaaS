# ARCHITECTURE.md — System Architecture

**Complements `PROJECT_SPEC.md`, `DATA_MODEL.md`, and `API_SPEC.md`.** Rust/Axum is the target backend runtime per `DECISIONS.md` D17. The previous Laravel source remains migration reference until the cutover review; it is not part of the target runtime.

---

## 1. Overview

```text
┌──────────────────┐       HTTP/JSON /api/v1       ┌──────────────────────┐
│ frontend/         │ ────────────────────────────► │ backend-rust/        │
│ Next.js App Router│ ◄──────────────────────────── │ Rust + Axum + Tokio  │
│ English / Spanish │          WebSocket            │ API / workers        │
└──────────────────┘                                └──────────┬───────────┘
                                                               │
                   ┌─────────────────┬────────────────────────┼──────────────┐
                   ▼                 ▼                        ▼              ▼
              PostgreSQL           Redis                  Groq Free      Integrations
              business data        cache/queues            chatbot        Documenso,
                                                                          payment providers
```

The frontend and backend communicate through the versioned API and documented WebSocket protocol. Neither imports implementation code from the other. This keeps `/api/v1` reusable by future clients.

---

## 2. Runtime and migration boundaries

- The Rust service uses Axum on Tokio and SQLx for PostgreSQL. Runtime dependencies and toolchain versions are pinned in Cargo manifests/lockfiles. API, queued work, scheduled work, and WebSockets run as distinct processes or service commands from the Rust codebase.
- `backend/` is retained only as a read-only behavior and schema reference while parity is built. It must not be mounted into, installed in, or started by target runtime containers or CI.
- `/api/v1`, the frontend's request and response shapes, existing PostgreSQL records, media references, and signed contract snapshots are preserved. Any contract change is documented in `API_SPEC.md` before implementation.
- Rust SQL migrations are versioned and must support both a fresh database and an upgrade of existing data. Back up and restore the real schema into an isolated test volume before a PostgreSQL major upgrade or cutover. Never delete or reuse existing volumes to test a migration.
- CI runs the Rust integration suite against fresh PostgreSQL 16.16 and 19.0 service containers. Keep the existing Compose `postgres_data` volume on PostgreSQL 16.16 until a separate backup/restore and staging cutover proves the new major version preserves its data. Do not point the current volume directly at PostgreSQL 19.
- The official PostgreSQL image changed its major-version data layout in PostgreSQL 18+: it declares `/var/lib/postgresql` as the volume and defaults `PGDATA` to `/var/lib/postgresql/<major>/docker`. Any 18+ target volume must use that layout and a verified migration procedure; the PostgreSQL 16 `/var/lib/postgresql/data` layout must not be assumed ([official image notes](https://hub.docker.com/_/postgres)).
- Browser auth is an HttpOnly session cookie protected by CSRF, as defined in `API_SPEC.md`. Admin authorization and verified 2FA are enforced on every admin route.

---

## 3. Repository structure

```text
/
├── frontend/
│   ├── app/[locale]/                 # next-intl, English and Spanish routes
│   │   ├── (public)/                 # Home, portfolio, services, blog, quote
│   │   ├── (auth)/                   # Login and registration
│   │   ├── dashboard/                # Authenticated client experience
│   │   └── admin/                    # Protected admin experience
│   ├── components/                   # Shared UI and domain components
│   ├── lib/                          # API client and utilities
│   ├── messages/                     # UI strings only; no business content
│   └── public/
├── backend-rust/
│   ├── Cargo.toml / Cargo.lock       # Pinned Rust dependency graph
│   ├── src/                          # Axum API, domain services, workers
│   ├── migrations/                   # Versioned SQLx PostgreSQL migrations
│   └── tests/                        # Unit, integration, and contract tests
├── backend/                          # Temporary legacy reference during cutover
├── infra/                            # Compose, container files, nginx
├── .github/workflows/                # Rust and frontend checks
├── docs/                             # Persistent system specifications
├── AGENTS.md
└── README.md
```

The Rust module layout may grow as specialist work lands, but data and API contracts remain controlled by `DATA_MODEL.md` and `API_SPEC.md`.

---

## 4. Docker Compose services

Compose keeps the existing support-service topology and data volumes. The application services are:

| Service | Responsibility | Dependencies |
|---|---|---|
| `frontend` | Next.js web application | Rust API |
| `backend` | Rust/Axum HTTP and WebSocket API | `postgres`, `redis` |
| `queue-worker` | Async notifications, chatbot escalation, and domain jobs | `postgres`, `redis` |
| `scheduler` | Retention, reminders, backup coordination, and periodic jobs | `postgres`, `redis` |
| `postgres` | Portfolio business data | — |
| `redis` | Cache, rate limits, and job transport | — |
| `nginx` | Reverse proxy for frontend, `/api/v1`, WebSockets, and media downloads | `frontend`, `backend` |

Umami, Listmonk, GlitchTip, Documenso, and Mailpit remain separate support services. Support services keep their own databases and named volumes. No support-service database is merged into the business database. Service image tags and health checks are pinned/reviewed by DevOps; production secrets are supplied by the operator and never committed.

Nginx and the Rust backend also share a dedicated internal `api_edge` network. Nginx has the stable address configured by `NGINX_PROXY_IP`, and the backend trusts `X-Real-IP` only from that exact address via `TRUSTED_PROXY_IP`. `API_EDGE_SUBNET` and `NGINX_PROXY_IP` may be overridden together when the default private range overlaps a host or VPN network. Nginx routes API, WebSocket, and media traffic through the backend's `backend-api` alias on this network; both services stay on the default network for the existing frontend and support-service paths. Staging and production keep the backend port unpublished.

Development, staging, and production use the same Rust application image with environment-specific configuration. Staging migration and restore checks run against isolated volumes. Existing local and staging volume names remain intact during backend replacement. The project toolchain is pinned to Rust 1.101.0 in the root `rust-toolchain.toml`; Docker and CI use the same stable release.

---

## 5. Code conventions

- **Backend:** stable Rust, Axum/Tokio, SQLx and parameterized queries. Keep route handlers thin, validation explicit, and business rules in testable domain services. Use transactions for multi-record financial, contract, and webhook operations.
- **Frontend:** components in `PascalCase`; hooks in `camelCase` prefixed with `use`; one component per file where practical.
- **API route names:** exactly as documented in `API_SPEC.md`. Update the contract before implementing a new route or changing a field.
- **UI strings:** `frontend/messages/{locale}.json`, never hardcoded in components.
- **Translatable business content:** database translation tables accessed through the API, never duplicated into `messages/`.
- **Dependencies:** commit lockfiles; use supported stable free/open-source components. No paid API or paid-tier fallback is permitted by `CONSTRAINTS.md`.

---

## 6. Payments and data integrity

Payment methods implement a Rust provider abstraction with one adapter per provider. The provider boundary owns checkout initiation and signature verification; shared domain logic owns payment state transitions. For every webhook, verify the signature before processing, then enforce `(method, provider_transaction_id)` idempotency at the database constraint as well as in application logic. Payment amounts derive from the signed contract's frozen quote snapshot, not browser input. See `SECURITY.md` and `API_SPEC.md` for required flow ordering.

The quote calculator reads the active category/product/modifier configuration from PostgreSQL. Price changes create history records. Contract snapshots are immutable after creation. Admin deactivation preserves records referenced by quotes or contracts.

---

## 7. External integrations

| Service | Integration point | Notes |
|---|---|---|
| **Groq** | Rust chatbot provider adapter | Free plan only, no payment method or paid fallback; offer human escalation when limited or unavailable |
| **Documenso** | `POST /webhooks/documenso` | Self-hosted support service; verify signatures before processing |
| **OpenBCB** | Payment provider adapter | Public BCB API; use sandbox/mocks where available during development |
| **PayPal / Binance Pay** | Payment provider adapters | Sandbox or mocks during development; verify webhook signatures and idempotency |
| **WhatsApp / Telegram** | Link generation | `wa.me` / `t.me` URLs; no paid API requirement |
| **Redis** | Cache and job transport | Self-hosted in development and deployment |

---

## 8. Environments and deployment

The project has local, staging, and production environments. Rust API, worker, and scheduler run separately from Next.js, with the same pinned source and configuration contracts across environments. A deployment target change is configuration/infrastructure work and must not require changing business logic.

Major dependency or PostgreSQL upgrades require a reproducible build, clean test suite, backup/restore proof, and staging verification before production cutover. Keep frontend fonts self-hosted so production builds do not depend on fetching Google Fonts.

---

## 9. Security at the architecture level

Full requirements are in `SECURITY.md`. CORS allows only the frontend origin. Admin endpoints require an authenticated session, role authorization, and verified 2FA. Mutations require CSRF protection. File uploads validate content and size server-side. Webhooks verify signatures first. Passwords use a standard password-hashing implementation; existing bcrypt hashes remain verifiable and can be upgraded on successful login. Secrets remain outside source control and are never included in fixtures or logs.
