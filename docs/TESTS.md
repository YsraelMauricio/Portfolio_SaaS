# TESTS.md — Testing Strategy & Definition of Done

**Complements `PROJECT_SPEC.md` v3.7, `ARCHITECTURE.md`, and `CONSTRAINTS.md`.** The same business rules must pass against a fresh database and a restored copy of the existing PostgreSQL data.

---

## 1. Tools and commands

- **Backend:** Rust unit and integration tests. Use an isolated PostgreSQL test database/volume for database behavior; never point migration tests at a developer's existing data volume.
- **Backend quality:** `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and `cargo test --all-targets` from the Rust service directory.
- **Frontend:** ESLint, TypeScript, Next.js production build, and Playwright end-to-end tests. Use `axe-core` in browser tests for accessibility checks.
- **CI:** GitHub Actions runs Rust and frontend checks on every pull request. No PR merges with a failing required check.
- **PostgreSQL matrix:** run the Rust database integration suite against disposable PostgreSQL 16.16 and 19.0 service containers. These fresh containers are compatibility checks, not permission to repoint an existing data volume.
- **Browser matrix:** Chromium, English and Spanish, desktop and mobile layouts, light and dark themes, keyboard-only navigation, and reduced-motion preference.

---

## 2. What must be tested (priority order)

1. **Quote calculation:** every category, product type, and modifier combination in test data returns exact price and delivery ranges. Deactivated rows must remain available to historical quote snapshots but not new public calculations.
2. **Payments:** every provider's valid and invalid signature paths; USD-to-BOB rounding and exchange-rate snapshots; rejected and confirmed events; provider-scoped duplicate `(method, provider_transaction_id)` handling including same-ID collisions across methods; concurrent duplicate webhook delivery; and contract-before-payment ordering.
3. **Contract snapshots:** changing a product price after a contract exists must not change that contract's `quote_snapshot`. Custom-project overrides must have the same validated shape.
4. **Feedback loop:** projects with `paused_days` or `scope_changed` are excluded correctly; only eligible completed projects affect recalibration.
5. **Authorization:** anonymous users and clients cannot reach admin routes; admin routes require role and verified 2FA; clients can access only their own quotes, projects, contracts, and payments.
6. **Cookie and CSRF auth:** cookie flags, CSRF bootstrap, mutation rejection without a valid CSRF token, logout invalidation, login throttling, OAuth state validation, and preservation/upgrade of existing password hashes.
7. **Account deletion:** a test advances past the configured retention period and verifies PII is anonymized while required billing and aggregate records remain.
8. **Rate limits and API contracts:** login is limited to 5/minute/IP, quote calculation to 30/minute/IP+session, and 2FA verification locks after five invalid codes for the original ten-minute TTL (including rejection of correct codes until expiry). Request and response shapes match `API_SPEC.md`; error responses do not expose secrets or stack traces.
9. **Media:** reject invalid MIME content, oversized files, unauthorized access, and path traversal; preserve references and download access through migration/restore.
10. **i18n:** every UI message key used by the frontend exists in `en.json` and `es.json`.

---

## 3. End-to-end regression flows

- Visitor configures each quote category and sees a real-time price and delivery range.
- Registered client saves and compares quotes, sees only their own projects, milestones, contract, and payment history, and exports/deletes their account.
- Admin completes login and 2FA, reviews dashboard metrics and recalibration, edits quote configuration, manages projects/milestones/contracts/payments, settings, CV, profile links, deleted users, maintenance, blog/comments, portfolio, and testimonials.
- Contract flow: draft → admin approval/send → Documenso test signing → payment request only after the signed webhook is verified.
- Payment flows use provider sandbox modes or local mocks. CI never sends real money or calls a paid AI/API plan.
- Chatbot persists the conversation, streams over the documented WebSocket protocol, handles Groq Free limits, and offers human escalation.
- Run the public/client/admin flows in English and Spanish, at desktop and mobile sizes, in both themes.

---

## 4. Migration and deployment checks

- Build a clean schema from versioned SQLx migrations.
- Restore a backup into an isolated database and apply all pending migrations; compare row counts, critical constraints/indexes, account records, contract snapshots, `is_test` flags, and media references before and after.
- Verify PostgreSQL major-version upgrade only from a tested backup/restore or supported upgrade procedure. Existing volumes must remain untouched until staging proves the cutover.
- Keep the existing Compose `postgres_data` volume on PostgreSQL 16.16 until the isolated backup/restore comparison and staging cutover both pass. PostgreSQL 18+ official images use `/var/lib/postgresql/<major>/docker` under the `/var/lib/postgresql` volume, so any target-19 volume must be designed for that layout rather than reusing the old 16 data path ([official image notes](https://hub.docker.com/_/postgres)).
- CI runs `infra/scripts/test-postgres-major-restore.sh`: it creates a synthetic PostgreSQL 16.16 fixture, dumps it with the PG16 client, restores it with the PG19 client, and checks row counts, named constraints, a signed contract snapshot, `is_test` flags, and contract/payment media references. This is a major-version compatibility rehearsal; it does not prove restoration of the user's live legacy backup or staging cutover.
- Validate all Compose files and run `nginx -t` against the pinned Nginx image. Assert Nginx has no direct alias or mount for the media root; public blog/portfolio images pass through the Axum collection-checked API route.
- Then start API, worker, scheduler, frontend, PostgreSQL, Redis, nginx, and support services on an isolated test stack. Check health endpoints, WebSocket proxying, static/media downloads and authorization, logs, and shutdown behavior.

---

## 5. What not to over-test

Avoid tests for framework internals or trivial formatting. Test the project's business rules, API contracts, security boundaries, database guarantees, and failure behavior. Parameterized-query safety is not a reason to skip testing authorization, validation, transaction boundaries, or data ownership.

---

## 6. Definition of Done

A task is complete only when all applicable items pass and the Reviewer has approved its branch:

- [ ] Relevant regression tests exist and pass.
- [ ] `cargo fmt --check`, Clippy, Rust tests, frontend lint/type checks/build, and applicable Playwright/axe tests pass.
- [ ] The implementation matches `DATA_MODEL.md` and `API_SPEC.md`; any required contract change is documented before or with implementation.
- [ ] No real credential or `.env` content appears in code, fixtures, logs, or Git history.
- [ ] Migration/restore and Compose checks pass for changes that touch the database or infrastructure.
- [ ] Commit messages follow the convention in `PROJECT_SPEC.md` §25 and CI is green.
- [ ] New architectural decisions are recorded in `DECISIONS.md` before the PR is opened.
- [ ] Auth, payment, and webhook changes have Security approval in addition to Reviewer approval.
