# Portfolio_SaaS — Portfolio & Services Platform

**Repository/technical name:** `Portfolio_SaaS`. **Public-facing identity:** the author's own name, not this repo name (`PROJECT_SPEC.md` §22 — no separate brand) — this title is for developers and agents working in the codebase, it is not what a site visitor sees.

A full-stack platform combining a technical portfolio, blog, and an interactive quoting/contracting system for web, mobile, desktop, and technical support services — built by Ysrael Mauricio Lopez Rossel as both a working business and the flagship demonstration piece of that same business.

## Stack

Next.js 16 / React 19 (frontend) · Rust 1.101.0 + Axum 0.8.9 + SQLx 0.9.1 (backend) · PostgreSQL · Redis · Docker Compose. Node 26.15.1 is pinned as the current secure Active LTS. PostgreSQL 19 is the target major, but the existing PostgreSQL 16 data volume stays on its current major until a backup/restore upgrade has passed. See `docs/ARCHITECTURE.md` and `docs/PROJECT_SPEC.md` for details.

## Getting started

```bash
git clone git@github.com:YsraelMauricio/Portfolio_SaaS.git && cd Portfolio_SaaS
cp frontend/.env.example frontend/.env.local
cp .env.example .env
docker compose -f infra/docker-compose.yml up -d --build
```

Frontend: `http://localhost:3000` · Backend API: `http://localhost:8000/api/v1` (development only; staging/production expose it through Nginx) · Mailpit UI: `http://localhost:8025`.

Run `nvm use` in the repository to select the Node version in `.nvmrc`. Keep real secrets out of committed files; use the operator's local environment when a value is needed.

## Documentation

Everything beyond this quick start lives in `docs/`, each file scoped to one concern:

| Document | What it covers |
|---|---|
| `PROJECT_SPEC.md` | The master specification — every product and architecture decision, start here for *what* this is |
| `ARCHITECTURE.md` | Folder structure, Docker services, code conventions, the `PaymentProvider` pattern |
| `DATA_MODEL.md` | Every table, field, and relationship — the source of truth for naming |
| `API_SPEC.md` | Every endpoint, grouped by domain |
| `STYLEGUIDE.md` | The "Índigo Profundo" design system — colors, type, the glass-surface recipe |
| `CONSTRAINTS.md` | The short list of things that are never up for reinterpretation |
| `DECISIONS.md` | Why things are the way they are — alternatives considered, reasoning |
| `SECURITY.md` | Implementation detail behind `PROJECT_SPEC.md`'s security section |
| `TESTS.md` | Testing strategy and Definition of Done |
| `PLAN.md` | The phased build roadmap |
| `TASKS.md` | The live, granular task checklist — check here for current project state |
| `AGENTS.md` | Multi-agent roles and handoff protocol |

If you're an agent picking up this project cold, read `AGENTS.md` §1 for the exact order.

## Status

Rust/Axum migration and full-regression work is tracked in `TASKS.md` Phase 9. The Laravel source remains temporary migration reference while API, data-restore, security, admin, frontend, and staging checks are completed.

## License / ownership

Proprietary. All rights reserved by the author.
