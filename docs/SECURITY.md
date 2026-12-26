# SECURITY.md — Security Implementation

**Complements `PROJECT_SPEC.md` v3.7, `CONSTRAINTS.md`, and `API_SPEC.md`.** Security-sensitive paths require both the general Reviewer and a Security review before merge.

---

## 1. Authentication and authorization

- **Password hashes:** use a vetted password-hashing implementation with Argon2id for new credentials. Continue verifying existing bcrypt hashes; upgrade them after a successful login without forcing a password reset.
- **Browser session:** use a high-entropy opaque token in an HttpOnly, Secure-in-production, SameSite cookie. Store only a one-way token hash server-side, set an expiry, rotate on authentication, and invalidate on logout. Do not put session secrets in JavaScript storage or logs.
- **Session cookie configuration:** Rust reads `SESSION_COOKIE_SECURE` as an explicit boolean override. If unset or invalid, it enables `Secure` for `APP_ENV=staging` and `APP_ENV=production`, and disables it for local development. `SESSION_LIFETIME_MINUTES` is canonical (5–43,200); `SESSION_LIFETIME` remains supported as a legacy minute-based alias. The session row expiry and both browser cookie max ages use the same resolved lifetime.
- **CSRF:** issue a separate CSRF cookie for the same-origin browser flow and require its value in the `X-XSRF-TOKEN` header on state-changing requests. Compare against the session-bound value in constant time. Reject missing or mismatched tokens.
- **CORS and origin:** allow only the configured frontend origin, with credentials enabled only for that explicit origin. Validate WebSocket origins and session ownership too.
- **OAuth:** use a cryptographically random one-time state value, validate it at callback, request only needed scopes, and bind provider identity to the correct account. Never trust an avatar URL as an upload; fetch and validate its content before storing it.
- **2FA:** use TOTP for administrators. Encrypt the stored secret at rest. Require an authenticated admin and verified second factor on every `/admin/*` business route; enrollment and verification routes are the only setup exceptions and still require the admin identity. Limit invalid verification codes to five per administrator over ten minutes across sessions. Once the fifth failure reaches the threshold, return 429 for every subsequent code, including a correct code, until the original ten-minute Redis key expires. A correct code must not clear an active lockout; successful verification clears the counter only before the threshold.
- **Ownership:** enforce user ownership in database queries for quotes, projects, contracts, payments, maintenance subscriptions, exports, and account deletion. Never trust a browser-supplied user ID.

---

## 2. Payment and contract security

- Verify each payment or Documenso webhook's cryptographic signature before reading or changing business state. Reject and log invalid signatures without partial writes.
- Enforce provider-scoped uniqueness of non-null `(payments.method, payments.provider_transaction_id)` in PostgreSQL. Application checks must be paired with a transaction and the database constraint to handle concurrent deliveries.
- Derive payment amounts from the signed contract's immutable `quote_snapshot`; never accept the amount as authoritative browser input.
- Capture `exchange_rate_used` when a charge is created. A later admin rate change must not rewrite payment history.
- Manual bank-transfer confirmation records the authenticated administrator's ID. It cannot be performed by a shared/system identity.
- Use provider sandbox modes or mocks in development, staging, and CI. Never send real payments from automated tests.

---

## 3. API and WebSocket protection

- Rate limits match `API_SPEC.md`: login 5 attempts/minute per socket peer IP (or trusted ingress client IP); quote calculation 30 requests/minute per IP+session; quote save 10/minute; lead handoff 5/minute; and TOTP verification five invalid codes per admin in ten minutes. Return a controlled 429 response and avoid exposing login-account existence through materially different failure behavior.
- The Rust API derives the client IP from Axum `ConnectInfo` by default. Trust `X-Real-IP` only when the TCP peer exactly matches `TRUSTED_PROXY_IP`, the Nginx address on the dedicated internal `api_edge` network. Nginx overwrites both `X-Real-IP` and `X-Forwarded-For` from the connected client address and never appends a client-controlled forwarding chain. Rust ignores `X-Forwarded-For` from every other peer. Keep staging and production backend ports unpublished; direct development connections use their socket peer address.
- Validate every request at the route boundary. Validate enum values, content type, field lengths, numeric ranges, URL schemes, and ownership. Unknown fields must not silently set privileged data.
- Use SQLx bind parameters for all user-controlled values; never concatenate them into SQL. Use explicit transactions around multi-step auth, payment, contract, and webhook state changes.
- Require role and 2FA checks on all admin routes, including newly added list/read endpoints. Public content routes expose only published/approved/visible records.
- Authenticate WebSocket upgrades, validate `Origin`, bind conversation access to its owner/session, cap message size, and rate-limit connections and messages.
- Return the standard API error envelope without stack traces, SQL details, hashes, or secret values. Trace request IDs, but redact cookies, CSRF headers, OAuth codes, webhook secrets, and payment data.

---

## 4. Uploads and downloads

- Validate actual file content/MIME server-side, not the client filename or extension alone. Enforce documented size and type limits per collection (CV PDF; avatar, proof, blog, and portfolio images).
- Generate storage keys server-side; normalize filenames; block path traversal and executable content. Store files only in the configured persistent media volume.
- Serve downloads through authorized API routes or short-lived signed URLs. A client must not be able to read another user's proof, contract, or private file by guessing an ID.

---

## 5. Data protection and secrets

- Never commit `.env` or real credentials. Use environment-provided secrets and variable names in example files only. Never echo secret-bearing environment values into terminal output, logs, screenshots, or tests.
- Soft-delete accounts, retain PII for the configured 60-day default, then anonymize through a scheduled Rust job. Preserve required billing records and aggregate reporting while removing personal fields.
- Account export contains only the authenticated user's own data. Restrict admin deleted-user views to the documented retention window.
- Preserve existing PostgreSQL records, media references, and frozen contract snapshots through migration. Back up and restore into an isolated volume before major database upgrades; never test destructive migrations against current volumes.
- Use least-privilege application database roles. Support services retain separate database instances and credentials.

---

## 6. Dependencies and infrastructure

- Pin Rust, Node, and container dependency versions in the appropriate manifests/lockfiles. Dependabot must cover Cargo and npm; review updates and run regression tests before merging.
- Keep production TLS at the configured edge/reverse proxy, redirect HTTP to HTTPS, and set secure cookie attributes in production.
- Run API, worker, scheduler, and support services with the least privileges practical. Health checks must not reveal sensitive configuration.
- Only free/open-source development services and free plans are permitted. Groq uses the free plan with no billing method or paid fallback; provider limits lead to human escalation.

---

## 7. If something goes wrong

1. Rotate the specific credential or signing secret suspected of compromise. Do not paste it into chat or commit it.
2. Review payment, contract, auth, and webhook audit records for the affected time window; confirm every processed payment webhook had a valid signature and unique provider transaction ID.
3. Preserve relevant logs and backups, restrict the affected account/service, then notify affected clients if required by the incident.
