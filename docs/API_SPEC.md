# API_SPEC.md — API Specification

**Complements `PROJECT_SPEC.md` v3.1 and `DATA_MODEL.md`.** All routes under `/api/v1/`. Standard JSON response shape across every endpoint:
```json
{ "data": {}, "meta": {}, "errors": [] }
```
Browser authentication uses an **HttpOnly session cookie and CSRF protection**. The browser first calls `GET /sanctum/csrf-cookie` at the API origin, sends cookies with requests, and includes the decoded `XSRF-TOKEN` cookie as `X-XSRF-TOKEN` on every state-changing request. Do not persist auth tokens in browser storage. Non-browser clients may use revocable bearer tokens if needed. Endpoints marked 🔒 require an authenticated principal; 🔒👑 additionally require the `admin` role and completed 2FA; unmarked = public.

---

## 1. Authentication

| Method | Route | Notes |
|---|---|---|
| POST | `/auth/register` | `{ name, email, password, password_confirmation }` → `{ user }`; establishes the browser session |
| POST | `/auth/login` | `{ email, password }` → `{ user }`; establishes the browser session |
| POST | `/auth/logout` | 🔒 |
| GET | `/auth/user` | 🔒 Current user |
| GET | `/auth/{provider}/redirect` | `provider` = `google`\|`github`\|`facebook` |
| GET | `/auth/{provider}/callback` | Creates/links the user, imports avatar into `media` (`avatar` collection) |
| POST | `/auth/2fa/enable` | Authenticated admin identity + CSRF required; generates a pending TOTP secret and returns `{ data: { secret, qr_code_url } }` where `qr_code_url` is an `otpauth://` URI for authenticator apps. Stored secrets use the existing Laravel encrypted-cast format and are not enabled until verification. |
| POST | `/auth/2fa/verify` | Authenticated admin identity + CSRF required; body `{ code }` (six digits). A valid code enables TOTP and marks the current browser session verified for 12 hours. Five invalid codes per admin in ten minutes return 429; a successful verification clears the counter. |
| DELETE | `/account` | 🔒 Soft-delete — sets `users.deleted_at`. Optional body `{ exit_survey_reason }` |
| GET | `/account/export` | 🔒 Returns JSON with all of the user's `quotes`, `projects`, `contracts` (data portability, section 16 of `PROJECT_SPEC.md`) |

---

## 2. Quote engine

| Method | Route | Notes |
|---|---|---|
| GET | `/quotes/categories` | Lists active `service_categories` |
| GET | `/quotes/product-types?category_id=` | Lists `product_types` for that category |
| GET | `/quotes/modifiers?product_type_id=` | Grouped by `modifier_groups`, with their `modifiers` |
| GET/POST/PATCH | `/admin/quotes/categories` | 🔒👑 Full management of `service_categories` — creating a new one (e.g. a future "AI Solutions" line) needs nothing beyond this endpoint, no code or deploy |
| GET/POST/PATCH | `/admin/quotes/product-types` | 🔒👑 Full management of `product_types`, including `base_price_usd`/`base_days_min`/`base_days_max`. A "package" (e.g. general hardware maintenance, section 9 of `PROJECT_SPEC.md`) is just a `product_type` with a bundled description — no separate mechanism |
| GET/POST/PATCH | `/admin/quotes/modifier-groups` | 🔒👑 Full management of `modifier_groups` |
| GET/POST | `/admin/quotes/modifiers` | 🔒👑 List and create `modifiers` |
| PATCH | `/admin/quotes/modifiers/{id}` | 🔒👑 Changing `price_impact_usd` or `time_impact_days` automatically creates a row in `price_change_history` — never overwritten without leaving a trail. This is the endpoint the quarterly feedback-loop suggestion (section 9) calls when the admin accepts a suggested adjustment |

**None of the four admin endpoints above ever issue a hard `DELETE`.** "Removing" a category, product type, group, or modifier is a `PATCH` setting `active: false` — a hard delete would orphan every historical `quote`/`quote_modifiers` row that already references it. Deactivated rows simply stop appearing in the public `GET` endpoints above, but stay intact for anything already quoted or contracted.
| POST | `/quotes/calculate` | No auth — real-time calculation. Body: `{ product_type_id, modifier_ids: [] }` → `{ estimated_price_min, estimated_price_max, estimated_days_min, estimated_days_max }`. **Same field names as the `quotes` table** in `DATA_MODEL.md` on purpose — when `/quotes/save` is called afterward, it's the same object, no renaming needed. Must respond in <300ms — without this, the "real time" requirement of the quote engine (section 9) isn't met. |
| GET | `/quotes/next-available-start-date` | Reads from `settings` (value editable by admin) — never calculated live against `projects` on every request |
| POST | `/quotes/save` | 🔒 CSRF required. Body `{ product_type_id, modifier_ids?: [], locale: "en"|"es" }`. The backend validates active catalog IDs, rejects any client-supplied price fields, and recalculates all estimate fields from PostgreSQL. Creates an owned `saved` quote and pivot rows in one transaction with `is_test: false`. Returns `201` with the saved quote and its frozen `quote_snapshot` (product name, max quoted price, timeline, selected modifier names, and technologies). Limit: 10 saves/minute per IP+session. |
| GET | `/quotes/mine?page=&per_page=` | 🔒 Lists only the authenticated user's quotes, newest first; defaults to page 1 and 20 rows, maximum 100 per page. Response `data` remains an array with pagination in `meta`. Quote labels use the frozen snapshot; pre-migration rows fall back to current catalog labels. |
| POST | `/quotes/{id}/send-as-lead` | 🔒 CSRF required. Changes only the owner's `saved` quote to `sent_as_lead`; a row lock makes retries idempotent. In the same transaction it creates one durable database notification per active admin in the Laravel-compatible `notifications` table. Non-owners receive 404. Limit: 5 attempts/minute per IP+session. |

---

## 3. Projects and contracts

| Method | Route | Notes |
|---|---|---|
| GET | `/projects` | 🔒 Client sees their own; admin sees all (with `?is_test=false` filter by default) |
| GET | `/projects/{id}` | 🔒 Includes `project_milestones` |
| PATCH | `/admin/projects/{id}` | 🔒👑 `{ status?, scope_changed? }` — partial update, both fields optional. Moving `status` to `delivered` sets `actual_delivery_date` (feeds the feedback loop, section 9); `cancelled` is a valid target from any non-terminal status. Setting `scope_changed: true` is what excludes this project from the quarterly feedback-loop comparison — this is the endpoint that field lives behind, there is no separate one |
| POST | `/admin/projects/{id}/milestones` | 🔒👑 |
| PATCH | `/admin/projects/{id}/pause-clock` | 🔒👑 Increments `paused_days` while waiting on the client |
| POST | `/admin/contracts` | 🔒👑 `{ project_id, quote_snapshot_override? }` — generates a `contracts` row with `status: draft`. If `project.quote_id` is present, `quote_snapshot` is copied automatically from that quote; if it's null (the custom-project path, `DATA_MODEL.md` §3), there's nothing to copy from, so `quote_snapshot_override` is **required** in that case, matching the exact shape defined for `quote_snapshot` in `DATA_MODEL.md` §3 — not a free-form object. **Does not trigger sending or payment.** |
| POST | `/admin/contracts/{id}/approve-send` | 🔒👑 Moves to `sent`, creates the document in Documenso, sends the email with the signing guide (section 11) |
| PATCH | `/admin/contracts/{id}/cancel` | 🔒👑 Valid from `draft`, `approved_pending_send`, or `sent` — not from `signed` (a signed contract is cancelled through the cancellation/refund process in section 11 of `PROJECT_SPEC.md`, not this endpoint) |
| GET | `/contracts/{id}` | 🔒 Client views their own — response includes a temporary signed URL to the PDF served from `media` (`contract_pdf` collection), not a bare stored path |
| POST | `/webhooks/documenso` | Webhook fired by Documenso on signing — **verify the payload's cryptographic signature before processing** (section 17). On confirmed signature: `status → signed`, calculates `confirmed_delivery_date` against the real current queue of `projects`, and **only then** triggers the payment request (section 11 — the order is fixed, never invert it) |

---

## 4. Payments

| Method | Route | Notes |
|---|---|---|
| POST | `/payments/initiate` | 🔒 `{ project_id, method, amount_usd, exchange_rate_override? }` → for `qr_bcb`, converts `amount_usd` to BOB using the current `exchange_rates` value (or `exchange_rate_override` if the admin set one for this specific client), rounds per section 13 of `PROJECT_SPEC.md`, returns the QR with that BOB amount and its `provider_checkout_id`; for `binance_pay`/`paypal`, returns a checkout link and exact provider checkout reference with no conversion (already USD); for `bank_transfer`, returns instructions in whichever `local_currency` the admin's account is set up for |
| POST | `/webhooks/payments/*` | Verify provider signature first, then idempotently match `(method, provider_transaction_id)`; otherwise require an exact initiated `provider_checkout_id` that identifies one pending payment with matching project, method and signed contract. Missing/unknown checkout references fail closed; webhook handlers never create payments. PayPal remains unavailable until API-backed signature verification is configured. |
| POST | `/webhooks/payments/binance` | Same pattern as PayPal, including the rejected-event case |
| POST | `/webhooks/payments/openbcb` | Same pattern — real-time status query against the BCB API, including the rejected-event case |
| POST | `/payments/{id}/proof` | 🔒 Owner uploads a bank-transfer proof file to `media` (`payment_proof` collection); the server validates the file signature, links it to `payments.proof_media_id`, and leaves `status` as `pending` |
| GET | `/payments/{id}/proof` | 🔒 Owner or a 2FA-verified admin views the private proof file; it is never served by the public `/media/{id}` route |
| PATCH | `/admin/payments/{id}/confirm` | 🔒👑 For bank transfer — `status → confirmed`, `confirmed_by_admin_id = current admin`. Optional `{ exchange_rate_override }` if a different rate was agreed with that client — recorded on `exchange_rate_used` and `exchange_rate_overridden_by_admin_id` |

---

## 5. Maintenance

| Method | Route | Notes |
|---|---|---|
| GET | `/maintenance/plans` | Public — active `maintenance_plans` |
| POST | `/maintenance/subscribe` | 🔒 `{ plan_id, billing_cycle }` → creates a `maintenance_subscriptions` row, triggers the same payment flow as a regular project |
| PATCH | `/maintenance/{id}/cancel` | 🔒 |
| PATCH | `/maintenance/{id}/pause` | 🔒 Client-facing, same as cancel — `maintenance_subscriptions.status → paused`. Without this, `paused` in `DATA_MODEL.md` §4 would be an enum value nothing could ever set |
| GET/POST/PATCH/DELETE | `/admin/maintenance/plans` | 🔒👑 CRUD for `maintenance_plans` |

---

## 6. Blog

| Method | Route | Notes |
|---|---|---|
| GET | `/blog/posts?locale=&pillar=` | Public — only `status: published`, joined with `blog_post_translations` for the requested locale; includes `featured_image_url` |
| GET | `/blog/posts/{slug}` | Public published post; includes the requested translation, approved comments, and `featured_image_url` |
| POST | `/blog/posts/{id}/comments` | 🔒 `status: pending` by default |
| GET | `/admin/blog/posts?locale=&page=&per_page=` | 🔒👑 All posts, including drafts and soft-deleted posts; translations, author, and `featured_image_url` included; paginated |
| POST | `/admin/blog/posts` | 🔒👑 `{ slug, pillar, status: draft\|published, published_at?, translations: [{ locale, title, summary, content, meta_title?, meta_description? }] }`; optional `featured_image` multipart file |
| GET | `/admin/blog/posts/{id}` | 🔒👑 Includes translations, author, and comments |
| PATCH | `/admin/blog/posts/{id}` | 🔒👑 Partial update of the POST fields |
| DELETE | `/admin/blog/posts/{id}` | 🔒👑 Soft-delete |
| GET | `/admin/blog/comments?status=pending\|approved\|rejected&page=&per_page=` | 🔒👑 Moderation queue across all posts; status filter optional; include author and post identifiers; paginated |
| PATCH | `/admin/blog/comments/{id}/moderate` | 🔒👑 `{ status: approved\|rejected }` |

---

## 7. Portfolio and testimonials

| Method | Route | Notes |
|---|---|---|
| GET | `/portfolio?tag=&locale=` | Filters on `technologies`; includes the requested translation and `featured_image_url` |
| GET | `/portfolio/{slug}` | Public project with requested translation and `featured_image_url` |
| GET | `/admin/portfolio?locale=` | 🔒👑 All projects, including soft-deleted projects, with translations and `featured_image_url` |
| POST | `/admin/portfolio` | 🔒👑 `{ slug, technologies?, demo_url?, repo_url?, is_this_platform?, sort_order, translations: [{ locale, title, description, key_result? }] }`; optional `featured_image` multipart file |
| GET | `/admin/portfolio/{id}` | 🔒👑 Includes translations, including for soft-deleted projects |
| PATCH | `/admin/portfolio/{id}` | 🔒👑 Partial update of the POST fields |
| DELETE | `/admin/portfolio/{id}` | 🔒👑 Soft-delete |
| GET | `/testimonials` | Only `status: approved` |
| POST | `/testimonials` | 🔒 `status: pending` |
| GET | `/admin/testimonials?status=pending\|approved\|rejected` | 🔒👑 All testimonials for moderation; status filter optional; ordered newest first |
| PATCH | `/admin/testimonials/{id}/approve` | 🔒👑 |
| PATCH | `/admin/testimonials/{id}/reject` | 🔒👑 Distinguishes "declined" from "not yet reviewed" — without this, `pending` would mean both |

---

## 8. Chatbot

| Method | Route | Notes |
|---|---|---|
| POST | `/chatbot/message` | `{ conversation_id?, message }` — creates a `chatbot_conversations` row if none exists (with `session_id` if anonymous), saves the user message, and returns the conversation id used by the WebSocket stream |
| GET (WebSocket upgrade) | `/ws/chatbot/{conversation_id}` | Authenticates the browser session or anonymous session, streams assistant response chunks, and persists the completed assistant message. This replaces Laravel Reverb while keeping the frontend streaming contract |
| POST | `/chatbot/escalate` | `{ conversation_id, channel }` — `channel` = `whatsapp`\|`telegram`\|`email`. Calls the AI SDK to summarize, saves to `chatbot_conversations.escalation_summary` and `escalation_channel`, `status → escalated` → returns `{ link }`: a `wa.me` URL for WhatsApp, a `t.me/{username}` URL for Telegram, or a `mailto:` URL for email, each with the summary URL-encoded in. **Always**, regardless of `channel`, also fires an email notification to the admin (section 20 of `PROJECT_SPEC.md`) — the client's channel choice and the admin's alert are independent, one doesn't replace the other |

---

## 9. Links, settings, and CV

| Method | Route | Notes |
|---|---|---|
| GET | `/profile-links` | Only `visible: true`, ordered |
| GET | `/admin/profile-links` | 🔒👑 All profile links, including hidden links, ordered by `sort_order` |
| PATCH | `/admin/profile-links` | 🔒👑 |
| GET | `/settings/public` | Only the safe-to-expose subset (contact info, next available start date) — **never** exposes full bank account details |
| PATCH | `/admin/settings` | 🔒👑 Invalidates the Redis cache on save |
| GET | `/cv` | Metadata: `{ file_name, updated_at, size_bytes }` — for the download card (section 23 of `PROJECT_SPEC.md`), no embedded viewer |
| GET | `/cv/download` | Serves the binary from `media` |
| POST | `/admin/cv` | 🔒👑 Replaces the active file |
| GET | `/media/{id}` | Public only for `blog_image` and `portfolio_image` collections, and for legacy Spatie `featured_image` media only when linked to a non-deleted portfolio project or a published, non-deleted blog post. Other collections return 404. Payment proofs, CV files, and signed contracts use their authorized endpoints and never expose a storage path. |

---

## 10. Admin — Business Intelligence

| Method | Route | Notes |
|---|---|---|
| GET | `/admin/dashboard/metrics` | 🔒👑 All metrics from section 18 of `PROJECT_SPEC.md`. Served from **precomputed** values (async job), never calculated live in the request — this needs to stay fast even with thousands of records |
| GET | `/admin/dashboard/recalibration` | 🔒👑 Quoted-vs-actual comparison by category (section 9 — feedback loop), with the list of highest-deviation projects |
| GET | `/admin/deleted-users` | 🔒👑 Users with `deleted_at` not null and `anonymized_at` null (still inside the retention window) — section 8 of `PROJECT_SPEC.md` |

---

## 11. Cross-cutting rules (apply to every endpoint above)

- **Rate limiting:** `POST /quotes/calculate` — 30 requests/minute; `POST /quotes/save` — 10/minute; `POST /quotes/{id}/send-as-lead` — 5/minute, each per socket peer IP+session (or the original client IP from a configured trusted Nginx peer); `POST /auth/login` — 5 attempts/minute per socket peer IP (or trusted ingress client IP); `POST /auth/2fa/verify` — 5 invalid codes per admin per 10 minutes. Once the fifth failure reaches the threshold, subsequent codes, including a correct code, return 429 until the original Redis TTL expires. Successful verification clears the counter only before lockout. Exact figures, enforced by the Rust backend. Only the peer configured as `TRUSTED_PROXY_IP` may supply the `X-Real-IP` client address. Nginx overwrites both `X-Real-IP` and `X-Forwarded-For` with `$remote_addr`; Rust ignores `X-Forwarded-For`.
- **CORS:** only the frontend's own domain is allow-listed.
- **`is_test`:** every write endpoint under `/admin/*` that creates a `quote`, `project`, `payment`, or `contract` must accept an optional `is_test` flag in the body — defaults to `false`.
- **Payment webhooks:** verify the signature first; deduplicate an existing `(method, provider_transaction_id)`; otherwise match exactly one initiated pending payment by `provider_checkout_id`, method, project, and signed contract. A missing reference or unmatched checkout is rejected and never creates a payment. PayPal fails closed until API-backed verification is configured.
