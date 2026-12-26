---
name: payment-provider-pattern
description: Use when implementing or reviewing Rust/Axum payment initiation and webhook handlers. Covers signature-first parsing, exact checkout correlation, provider-scoped idempotency, SQLx transactions, and fail-closed providers.
license: Proprietary
compatibility: opencode
metadata:
  project: portfolio-platform
  owner: backend
---

## What I do

I define the provider boundary for the Rust/Axum API in `backend-rust/src/payments.rs`. Every payment provider follows the same security and persistence order so new providers cannot weaken webhook verification, checkout matching, or transaction idempotency.

## Provider boundary

Provider-specific Axum handlers own request verification and call the shared webhook processor only after successful verification. Keep provider method names aligned with the `payments.method` values: `qr_bcb`, `binance_pay`, and `paypal`.

The provider contract must support:

- Creating a pending payment only from an authenticated, authorized request tied to a signed contract and its immutable `quote_snapshot`.
- Returning a unique `provider_checkout_id` for that payment, method, and project.
- Verifying a webhook using the provider's real signature or transmission-verification protocol.
- Extracting provider transaction ID, checkout reference, project/contract identifiers, status, and amount fields only after signature verification.

## Mandatory webhook order

1. Read the exact request bytes and provider signature headers needed for verification. Do not parse JSON, query payment state, or mutate business rows first.
2. Verify the provider signature. Reject invalid or missing signatures without partial writes. PayPal remains unavailable until API-backed webhook verification is configured; an HMAC guess or client secret alone is not acceptable.
3. Parse the verified payload and validate bounded identifiers and event status.
4. Look up idempotency by the provider method and raw transaction ID together: `(payments.method, payments.provider_transaction_id)`. A transaction ID from another provider is unrelated and must never acknowledge this event.
5. In a SQLx transaction, lock and match exactly one initiated pending payment by `provider_checkout_id`, provider method, project, signed contract, and the frozen contract amount. A webhook never creates a payment and never trusts the payload amount over `quote_snapshot`.
6. Update that pending row with the raw provider transaction ID, status, verified-signature flag, and payment timestamps. The database's composite unique index on `(method, provider_transaction_id)` is the concurrent-delivery backstop.
7. Commit the SQLx transaction. Same-provider duplicate deliveries return the existing payment idempotently; mismatched checkout references or unknown payments fail closed.

Success and recognized rejection events both update the matched pending payment (`confirmed` or `rejected`). Unsupported event types, amount mismatches, and events for a different project, method, or contract do not mutate payment state.

## Provider-specific behavior

- **OpenBCB (`qr_bcb`):** verify the configured HMAC before JSON parsing. Match the generated checkout reference. Convert the signed contract's USD amount using the captured BOB rate; reject mismatched local totals.
- **Binance Pay (`binance_pay`):** verify the Binance signature before parsing. Match `merchantTradeNo` to the stored checkout reference and preserve the provider's raw `prepayId` as its transaction ID.
- **PayPal (`paypal`):** fail closed until the official API-backed transmission verification flow is configured and tested. Do not acknowledge a signed or unsigned event through a placeholder verifier.
- **Bank transfer (`bank_transfer`):** there is no provider webhook. A client submits proof; a 2FA-verified admin confirms via `PATCH /admin/payments/{id}/confirm`, which records `confirmed_by_admin_id`.

## Fields to preserve

- `amount_usd` comes from the signed contract snapshot, never from authoritative browser or webhook input.
- `local_currency`, `amount_local`, and `exchange_rate_used` are populated for QR and bank transfer flows when applicable. Binance Pay and PayPal remain USD.
- `exchange_rate_overridden_by_admin_id` is set only when this payment used an explicit admin override.
- `webhook_signature_verified` is set only after that request's provider verification succeeds.
- `is_test` remains attached to the initiated payment; do not create or toggle test state during webhook handling.

## When to use me

Use this skill for changes to `backend-rust/src/payments.rs`, payment routes, provider signatures, checkout references, transaction-ID constraints, or webhook tests. Load it with `docs/SECURITY.md`, `docs/API_SPEC.md`, and `docs/DATA_MODEL.md` for payment review.
