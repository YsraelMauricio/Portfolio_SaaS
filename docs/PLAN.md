# PLAN.md — Phased Roadmap

**Complements `PROJECT_SPEC.md` v3.7.** Phases 0–8 record the original product build and remain a source of product requirements. Their Laravel implementation steps are historical and must not guide new work. Phase 9 is active: Rust/Axum replacement, completion of outstanding client/admin features, visual correction, and full regression. `TASKS.md` is the live checklist.

---

### Phase 0 — Original scaffolding & infrastructure (historical)
The initial Laravel and Next.js scaffolding, Compose topology, GitHub repository, and CI setup were completed. Phase 9 replaces the backend-specific scaffolding and CI while preserving the rest of the product topology and data volumes.

### Phase 1 — Original data layer & auth (historical)
The existing database schema and Laravel auth are the compatibility baseline. Phase 9 reimplements the documented schema and auth contract in Rust, preserving records, cookies, OAuth, roles, and 2FA.

### Phase 2 — Quote engine
The centerpiece feature. `service_categories`/`product_types`/`modifier_groups`/`modifiers` seeded with real data (all five categories from `PROJECT_SPEC.md` section 9, including the WordPress option and Technical Support). The calculation service, the real-time `/quotes/calculate` endpoint, the wizard UI, save/compare for registered users, the "next available start date" display, and the full admin CRUD for the quote structure itself (section 18). Exit test: a visitor can configure and see a live price/time range for every category without an account.

### Phase 3 — Contracts & payments
`PaymentProvider` implementations for all four methods, each webhook with signature verification and idempotency from day one (never added "later"). Documenso integration and the fixed draft → approve → sign → payment order. Partial payment support. Exit test: a full contract-to-paid-deposit cycle works in each provider's sandbox mode.

### Phase 4 — Client dashboard & admin panel
Project pipeline and milestones, client-facing progress view, admin project/lead/contract management, the deleted-accounts view, site `settings` management, CV upload. BI dashboard with precomputed metrics, including the quarterly feedback-loop suggestion view. Exit test: an admin can run the business end to end without touching the database directly.

### Phase 5 — Content & i18n
Blog (admin CRUD, translations, comments), portfolio (including this platform itself as a case study once far enough along to describe), testimonials. Full `next-intl` wiring across every page, not just the pages built so far — this is also the point to audit Phases 1-4's UI for hardcoded strings that should have been in `messages/`.

### Phase 6 — Original chatbot & escalation (historical)
The prior chatbot used Laravel/Reverb. Phase 9 replaces it with Rust persistence and WebSockets. Groq Free is the only AI provider; human escalation handles provider limits and outages.

### Phase 7 — Design pass
This is deliberately its own phase, not something assumed to happen inline during Phases 1-6: full Liquid Glass application per `STYLEGUIDE.md`, light/dark mode across every screen built so far, the "vidrio liviano" performance fallback, and the full accessibility checklist — done as a dedicated pass so it doesn't get diluted piecemeal across six other phases' worth of feature pressure.

### Phase 8 — Launch readiness
SEO implementation (`PROJECT_SPEC.md` section 24), the full launch checklist (section 26), staging environment validation with seeded test data (`is_test` flag exercised end to end), and the quarterly feedback-loop reminder/alert confirmed working before the first real quarter can even complete.

### Phase 9 — Rust backend migration, admin recovery & full regression

This refactor replaces Laravel with Rust/Axum and SQLx while preserving the existing PostgreSQL data, media, `/api/v1` behavior, and all product workflows. The Laravel implementation remains available as a parity reference until the Rust service passes the contract, data-restore, security, browser, and staging gates. The phase also completes the previously unchecked Phase 4/5 product work and audits every public, client, and admin flow; see `TASKS.md` P9-1 through P9-15.

The Orchestrator assigns one specialist per task and tracks one branch and verified commit per task. Frontend/design and infrastructure work can run alongside backend slices after the API contract is fixed. Reviewer approval is required for every PR; Security also reviews auth, payment, and webhook work. AI and development dependencies must remain zero-cost, with no paid billing fallback.

---

**Deferred past this plan entirely** (per `PROJECT_SPEC.md` section 27): real credentials, which the author loads directly; OpenCode-specific configuration syntax is checked against current OpenCode docs before changing that configuration. No secondary chatbot provider is configured; the system offers human escalation when Groq Free cannot serve a request.
