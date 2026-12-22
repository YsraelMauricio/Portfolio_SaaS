use std::str::FromStr;

use axum::{
    Json,
    body::Body,
    body::Bytes,
    extract::{Multipart, Path, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::Response,
};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Sha256, Sha512};
use sqlx::Row;

use crate::{ApiError, AppState, auth, quotes};

const DEFAULT_EXCHANGE_RATE: Decimal = Decimal::from_parts(686, 0, 0, false, 2);
const MAX_PROOF_BYTES: usize = 10 * 1024 * 1024;
const PAYMENT_MODEL_TYPE: &str = "App\\Models\\Payment";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct InitiatePaymentRequest {
    project_id: i64,
    method: String,
    amount_usd: Option<Decimal>,
    exchange_rate_override: Option<Decimal>,
}

pub(crate) async fn initiate(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<InitiatePaymentRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The payment request is invalid.".into()))?;
    if request.project_id < 1
        || !matches!(
            request.method.as_str(),
            "qr_bcb" | "binance_pay" | "paypal" | "bank_transfer"
        )
        || request
            .amount_usd
            .is_some_and(|amount| amount <= Decimal::ZERO)
        || request
            .exchange_rate_override
            .is_some_and(|rate| rate <= Decimal::ZERO || rate > Decimal::new(100_000, 0))
    {
        return Err(ApiError::BadRequest(
            "The payment request is invalid.".into(),
        ));
    }
    let project = sqlx::query("SELECT user_id, is_test FROM projects WHERE id = $1")
        .bind(request.project_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    let owner_id: i64 = project.get("user_id");
    let is_test: bool = project.get("is_test");
    let is_admin = is_admin_role(&state, session.user_id).await?;
    if owner_id != session.user_id && !is_admin {
        return Err(ApiError::NotFound("Project not found.".into()));
    }
    if is_admin {
        auth::require_admin_2fa(&state, &headers).await?;
    }
    if request.exchange_rate_override.is_some() && !is_admin {
        return Err(ApiError::Forbidden(
            "Only an administrator can override the exchange rate.".into(),
        ));
    }
    if request.exchange_rate_override.is_some()
        && !matches!(request.method.as_str(), "qr_bcb" | "bank_transfer")
    {
        return Err(ApiError::BadRequest(
            "Exchange-rate overrides apply only to QR and bank-transfer payments.".into(),
        ));
    }

    let contract = sqlx::query(
        "SELECT id, quote_snapshot FROM contracts WHERE project_id = $1 AND status = 'signed' \
         ORDER BY signed_at DESC NULLS LAST, id DESC LIMIT 1",
    )
    .bind(request.project_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(
            "This project has no signed contract. Payment cannot be initiated without a signed contract."
                .into(),
        )
    })?;
    let contract_id: i64 = contract.get("id");
    let snapshot: Value = contract.get("quote_snapshot");
    let amount_usd = snapshot_decimal(&snapshot["price_usd"]).ok_or_else(|| {
        ApiError::BadRequest("The contract has an invalid amount. Please contact support.".into())
    })?;
    if amount_usd <= Decimal::ZERO {
        return Err(ApiError::BadRequest(
            "The contract has an invalid amount. Please contact support.".into(),
        ));
    }
    if request
        .amount_usd
        .is_some_and(|provided| (provided - amount_usd).abs() > Decimal::new(1, 2))
    {
        return Err(ApiError::BadRequest(format!(
            "The provided amount does not match the signed contract amount of ${amount_usd:.2}."
        )));
    }

    let (local_currency, exchange_rate, amount_local) = match request.method.as_str() {
        "qr_bcb" => {
            let rate = selected_exchange_rate(
                &state,
                "openbcb_exchange_rate",
                request.exchange_rate_override,
            )
            .await?;
            (
                Some("BOB".to_owned()),
                Some(rate),
                Some(round_money(amount_usd * rate)),
            )
        }
        "bank_transfer" => {
            let currency = setting(&state, "bank_transfer_currency")
                .await?
                .unwrap_or_else(|| "BOB".into());
            if currency != "BOB" && currency != "USD" {
                return Err(ApiError::Unavailable(
                    "bank-transfer currency settings are invalid",
                ));
            }
            let rate = selected_exchange_rate(
                &state,
                "bank_transfer_exchange_rate",
                request.exchange_rate_override,
            )
            .await?;
            let local_amount = if currency == "BOB" {
                round_money(amount_usd * rate)
            } else {
                amount_usd
            };
            (Some(currency), Some(rate), Some(local_amount))
        }
        _ => (None, None, None),
    };

    let mut tx = state.db.begin().await?;
    let payment = sqlx::query(
        "INSERT INTO payments (project_id, contract_id, amount_usd, method, local_currency, \
         amount_local, exchange_rate_used, exchange_rate_overridden_by_admin_id, status, is_test) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'pending', $9) \
         RETURNING id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
         exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
         webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
         is_test, created_at, updated_at",
    )
    .bind(request.project_id)
    .bind(contract_id)
    .bind(amount_usd)
    .bind(&request.method)
    .bind(&local_currency)
    .bind(amount_local)
    .bind(exchange_rate)
    .bind(request.exchange_rate_override.map(|_| session.user_id))
    .bind(is_test)
    .fetch_one(&mut *tx)
    .await?;
    let payment_id: i64 = payment.get("id");
    let provider_data = provider_instructions(
        &state,
        ProviderInstructionInput {
            payment_id,
            project_id: request.project_id,
            method: &request.method,
            amount_usd,
            local_currency,
            amount_local,
            exchange_rate,
        },
    )
    .await?;
    tx.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "data": {
                "payment": payment_value(payment),
                "contract": {"id": contract_id, "project_id": request.project_id, "quote_snapshot": snapshot},
                "provider_data": provider_data
            }
        })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmPaymentRequest {
    exchange_rate_override: Option<Decimal>,
}

pub(crate) async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(payment_id): Path<i64>,
    request: Result<Json<ConfirmPaymentRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The payment confirmation is invalid.".into()))?;
    if request
        .exchange_rate_override
        .is_some_and(|rate| rate <= Decimal::ZERO || rate > Decimal::new(100_000, 0))
    {
        return Err(ApiError::BadRequest(
            "The exchange rate override is invalid.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    let current = sqlx::query(
        "SELECT p.method, p.status, p.amount_usd, p.local_currency, \
         c.status AS contract_status FROM payments p \
         LEFT JOIN contracts c ON c.id = p.contract_id WHERE p.id = $1 FOR UPDATE OF p",
    )
    .bind(payment_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::NotFound("Payment not found.".into()))?;
    let method: String = current.get("method");
    let status: String = current.get("status");
    let contract_status: Option<String> = current.get("contract_status");
    let amount_usd: Decimal = current.get("amount_usd");
    let local_currency: Option<String> = current.get("local_currency");
    if status != "pending" {
        return Err(ApiError::BadRequest(format!(
            "Only pending payments can be confirmed. Current status: {status}."
        )));
    }
    if method != "bank_transfer" {
        return Err(ApiError::BadRequest(
            "Only bank-transfer payments can be confirmed manually.".into(),
        ));
    }
    if contract_status.as_deref() != Some("signed") {
        return Err(ApiError::BadRequest(
            "Payments can only be confirmed against a signed contract.".into(),
        ));
    }
    let amount_local = request.exchange_rate_override.map(|rate| {
        if local_currency.as_deref() == Some("BOB") {
            round_money(amount_usd * rate)
        } else {
            amount_usd
        }
    });
    let row = sqlx::query(
        "UPDATE payments SET status = 'confirmed', confirmed_by_admin_id = $1, paid_at = now(), \
         exchange_rate_used = COALESCE($2, exchange_rate_used), \
         amount_local = COALESCE($3, amount_local), \
         exchange_rate_overridden_by_admin_id = CASE WHEN $2 IS NULL \
             THEN exchange_rate_overridden_by_admin_id ELSE $1 END, updated_at = now() \
         WHERE id = $4 RETURNING id, project_id, contract_id, amount_usd, method, local_currency, \
         amount_local, exchange_rate_used, exchange_rate_overridden_by_admin_id, \
         provider_transaction_id, webhook_signature_verified, status, proof_media_id, \
         confirmed_by_admin_id, paid_at, is_test, created_at, updated_at",
    )
    .bind(admin.user_id)
    .bind(request.exchange_rate_override)
    .bind(amount_local)
    .bind(payment_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"data": payment_value(row)})))
}

pub(crate) async fn upload_proof(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(payment_id): Path<i64>,
    mut multipart: Multipart,
) -> Result<Json<Value>, ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    auth::verify_session_csrf(&headers, &session)?;
    let payment_access = sqlx::query(
        "SELECT p.method, p.status, pr.user_id FROM payments p \
         JOIN projects pr ON pr.id = p.project_id WHERE p.id = $1",
    )
    .bind(payment_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Payment not found.".into()))?;
    let owner_id: i64 = payment_access.get("user_id");
    if owner_id != session.user_id && !is_admin_role(&state, session.user_id).await? {
        return Err(ApiError::NotFound("Payment not found.".into()));
    }
    if owner_id != session.user_id {
        auth::require_admin_2fa(&state, &headers).await?;
    }
    let method: String = payment_access.get("method");
    let status: String = payment_access.get("status");
    if method != "bank_transfer" {
        return Err(ApiError::BadRequest(
            "Proof upload is only supported for bank-transfer payments.".into(),
        ));
    }
    if status != "pending" {
        return Err(ApiError::BadRequest(format!(
            "Can only upload proof for pending payments. Current status: {status}."
        )));
    }
    let mut upload: Option<(String, String, Vec<u8>)> = None;
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::BadRequest("The payment proof form is invalid.".into()))?
    {
        if field.name() != Some("proof") || upload.is_some() {
            return Err(ApiError::BadRequest(
                "Provide exactly one uploaded file in the `proof` field.".into(),
            ));
        }
        let filename = field
            .file_name()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::BadRequest("The proof file needs a filename.".into()))?;
        let mut bytes = Vec::new();
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|_| ApiError::BadRequest("The payment proof file is invalid.".into()))?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_PROOF_BYTES {
                return Err(ApiError::BadRequest(
                    "The payment proof may not exceed 10 MB.".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let (filename, mime_type) = validate_proof_file(&filename, &bytes)?;
        upload = Some((filename, mime_type, bytes));
    }
    let (file_name, mime_type, bytes) =
        upload.ok_or_else(|| ApiError::BadRequest("A payment proof file is required.".into()))?;
    let mut tx = state.db.begin().await?;
    let payment = sqlx::query("SELECT status, method FROM payments WHERE id = $1 FOR UPDATE")
        .bind(payment_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::NotFound("Payment not found.".into()))?;
    let current_status: String = payment.get("status");
    let current_method: String = payment.get("method");
    if current_method != "bank_transfer" || current_status != "pending" {
        return Err(ApiError::Conflict(
            "The payment is no longer eligible for proof upload.".into(),
        ));
    }
    let size = i64::try_from(bytes.len())
        .map_err(|_| ApiError::BadRequest("The payment proof file is too large.".into()))?;
    let media_id: i64 = sqlx::query_scalar(
        "INSERT INTO media (model_type, model_id, collection_name, name, file_name, mime_type, \
         disk, conversions_disk, size, manipulations, custom_properties, generated_conversions, \
         responsive_images, created_at, updated_at) \
         VALUES ($1, $2, 'payment_proof', $3, $4, $5, 'local', NULL, $6, '{}'::JSONB, \
         '{}'::JSONB, '{}'::JSONB, '{}'::JSONB, now(), now()) RETURNING id",
    )
    .bind(PAYMENT_MODEL_TYPE)
    .bind(payment_id)
    .bind(format!("payment_proof_{payment_id}"))
    .bind(&file_name)
    .bind(&mime_type)
    .bind(size)
    .fetch_one(&mut *tx)
    .await?;
    let directory = crate::media::media_root().join(media_id.to_string());
    let destination = directory.join(&file_name);
    let temporary = directory.join(format!(".{file_name}.upload"));
    let write_result = async {
        tokio::fs::create_dir_all(&directory).await?;
        let mut file = tokio::fs::File::create(&temporary).await?;
        use tokio::io::AsyncWriteExt;
        file.write_all(&bytes).await?;
        file.sync_all().await?;
        tokio::fs::rename(&temporary, &destination).await
    }
    .await;
    if write_result.is_err() {
        let _ = tokio::fs::remove_file(&temporary).await;
        let _ = tokio::fs::remove_file(&destination).await;
        return Err(ApiError::Unavailable("media storage is unavailable"));
    }
    let updated = sqlx::query(
        "UPDATE payments SET proof_media_id = $1, updated_at = now() WHERE id = $2 \
         RETURNING id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
         exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
         webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
         is_test, created_at, updated_at",
    )
    .bind(media_id)
    .bind(payment_id)
    .fetch_one(&mut *tx)
    .await;
    let row = match updated {
        Ok(row) => row,
        Err(error) => {
            let _ = tokio::fs::remove_file(&destination).await;
            return Err(error.into());
        }
    };
    if tx.commit().await.is_err() {
        let _ = tokio::fs::remove_file(&destination).await;
        return Err(ApiError::Internal);
    }
    Ok(Json(json!({
        "data": {
            "payment": payment_value(row),
            "proof": {
                "id": media_id,
                "file_name": file_name,
                "mime_type": mime_type,
                "size_bytes": size
            }
        }
    })))
}

pub(crate) async fn download_proof(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(payment_id): Path<i64>,
) -> Result<Response, ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    let payment = sqlx::query(
        "SELECT pr.user_id, p.proof_media_id FROM payments p \
         JOIN projects pr ON pr.id = p.project_id WHERE p.id = $1",
    )
    .bind(payment_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Payment proof not found.".into()))?;
    let owner_id: i64 = payment.get("user_id");
    if owner_id != session.user_id && !is_admin_role(&state, session.user_id).await? {
        return Err(ApiError::NotFound("Payment proof not found.".into()));
    }
    if owner_id != session.user_id {
        auth::require_admin_2fa(&state, &headers).await?;
    }
    let media_id: Option<i64> = payment.get("proof_media_id");
    let media_id = media_id.ok_or_else(|| ApiError::NotFound("Payment proof not found.".into()))?;
    let media = sqlx::query(
        "SELECT file_name, mime_type, size FROM media WHERE id = $1 AND model_type = $2 \
         AND model_id = $3 AND collection_name = 'payment_proof'",
    )
    .bind(media_id)
    .bind(PAYMENT_MODEL_TYPE)
    .bind(payment_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Payment proof not found.".into()))?;
    let file_name: String = media.get("file_name");
    let mime_type: Option<String> = media.get("mime_type");
    let size: i64 = media.get("size");
    let path = crate::media::find_media_path(media_id, &file_name)
        .await?
        .ok_or_else(|| ApiError::NotFound("Payment proof not found.".into()))?;
    let bytes = tokio::fs::read(path)
        .await
        .map_err(|_| ApiError::Unavailable("media storage is unavailable"))?;
    let content_type = match mime_type.as_deref() {
        Some("image/jpeg") => "image/jpeg",
        Some("image/png") => "image/png",
        Some("image/gif") => "image/gif",
        Some("image/webp") => "image/webp",
        Some("application/pdf") => "application/pdf",
        _ => return Err(ApiError::NotFound("Payment proof not found.".into())),
    };
    let mut response = Response::new(Body::from(bytes));
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("inline; filename=\"{file_name}\""))
            .map_err(|_| ApiError::Internal)?,
    );
    response.headers_mut().insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&size.to_string()).map_err(|_| ApiError::Internal)?,
    );
    response.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn paypal_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    verify_paypal_signature(&state, &headers, &body)?;
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("The payment webhook payload is invalid.".into()))?;
    process_webhook(&state, "paypal", &payload).await
}

pub(crate) async fn binance_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let secret = state
        .payment_webhook_config
        .binance_pay_secret_key
        .as_deref()
        .ok_or(ApiError::Unavailable(
            "Binance Pay webhook verification is not configured",
        ))?;
    let signature = header_text(&headers, "binancepay-signature").ok_or(ApiError::Unauthorized)?;
    if !valid_hmac_sha512(secret.as_bytes(), &body, signature) {
        return Err(ApiError::Unauthorized);
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("The payment webhook payload is invalid.".into()))?;
    process_webhook(&state, "binance_pay", &payload).await
}

pub(crate) async fn openbcb_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let secret = state
        .payment_webhook_config
        .openbcb_api_token
        .as_deref()
        .ok_or(ApiError::Unavailable(
            "OpenBCB webhook verification is not configured",
        ))?;
    let signature = header_text(&headers, "x-openbcb-signature").ok_or(ApiError::Unauthorized)?;
    if !valid_hmac_sha256(secret.as_bytes(), &body, signature) {
        return Err(ApiError::Unauthorized);
    }
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("The payment webhook payload is invalid.".into()))?;
    process_webhook(&state, "qr_bcb", &payload).await
}

fn verify_paypal_signature(
    state: &AppState,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), ApiError> {
    let webhook_id = state
        .payment_webhook_config
        .paypal_webhook_id
        .as_deref()
        .ok_or(ApiError::Unavailable(
            "PayPal webhook verification is not configured",
        ))?;
    let secret = state
        .payment_webhook_config
        .paypal_client_secret
        .as_deref()
        .ok_or(ApiError::Unavailable(
            "PayPal webhook verification is not configured",
        ))?;
    if state
        .payment_webhook_config
        .paypal_client_id
        .as_ref()
        .is_some_and(|value| !value.is_empty())
    {
        return Err(ApiError::Unavailable(
            "PayPal API-backed webhook verification is not configured",
        ));
    }
    verify_paypal_hmac(headers, body, webhook_id, secret)
}

fn verify_paypal_hmac(
    headers: &HeaderMap,
    body: &[u8],
    webhook_id: &str,
    secret: &str,
) -> Result<(), ApiError> {
    let transmission_id =
        header_text(headers, "paypal-transmission-id").ok_or(ApiError::Unauthorized)?;
    let transmission_time =
        header_text(headers, "paypal-transmission-time").ok_or(ApiError::Unauthorized)?;
    let _certificate_url = header_text(headers, "paypal-cert-url").ok_or(ApiError::Unauthorized)?;
    let _auth_algorithm = header_text(headers, "paypal-auth-algo").ok_or(ApiError::Unauthorized)?;
    let signature =
        header_text(headers, "paypal-transmission-sig").ok_or(ApiError::Unauthorized)?;
    let signed_message = format!(
        "{transmission_id}|{transmission_time}|{webhook_id}|{}",
        crc32(body)
    );
    if !valid_hmac_sha256(secret.as_bytes(), signed_message.as_bytes(), signature) {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

async fn process_webhook(
    state: &AppState,
    method: &str,
    payload: &Value,
) -> Result<Json<Value>, ApiError> {
    let WebhookFields {
        transaction_id,
        project_id,
        requested_contract_id,
        event,
        amount_local,
        exchange_rate,
        reported_amount,
    } = webhook_fields(method, payload)?;
    if transaction_id.is_empty() || transaction_id.chars().count() > 255 || project_id < 1 {
        return Err(ApiError::BadRequest(
            "The payment webhook identifiers are invalid.".into(),
        ));
    }
    let status = webhook_status(method, &event)?;
    if let Some(existing) = sqlx::query(
        "SELECT id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
         exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
         webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
         is_test, created_at, updated_at FROM payments WHERE provider_transaction_id = $1",
    )
    .bind(&transaction_id)
    .fetch_optional(&state.db)
    .await?
    {
        return Ok(Json(
            json!({"data": payment_value(existing), "duplicate": true}),
        ));
    }
    let mut tx = state.db.begin().await?;
    let project = sqlx::query("SELECT is_test FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    let is_test: bool = project.get("is_test");
    let contract = if let Some(contract_id) = requested_contract_id {
        sqlx::query(
            "SELECT id, quote_snapshot FROM contracts WHERE id = $1 AND project_id = $2 \
             AND status = 'signed'",
        )
        .bind(contract_id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "SELECT id, quote_snapshot FROM contracts WHERE project_id = $1 AND status = 'signed' \
             ORDER BY signed_at DESC NULLS LAST, id DESC LIMIT 1",
        )
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?
    }
    .ok_or_else(|| {
        ApiError::BadRequest("The webhook does not reference a signed contract.".into())
    })?;
    let contract_id: i64 = contract.get("id");
    let snapshot: Value = contract.get("quote_snapshot");
    let amount_usd = snapshot_decimal(&snapshot["price_usd"])
        .filter(|amount| *amount > Decimal::ZERO)
        .ok_or_else(|| ApiError::BadRequest("The signed contract amount is invalid.".into()))?;
    if reported_amount.is_some_and(|reported| (reported - amount_usd).abs() > Decimal::new(1, 2)) {
        return Err(ApiError::BadRequest(
            "The webhook amount does not match the signed contract.".into(),
        ));
    }
    if amount_local.is_some_and(|amount| amount <= Decimal::ZERO)
        || exchange_rate
            .is_some_and(|rate| rate <= Decimal::ZERO || rate > Decimal::new(100_000, 0))
    {
        return Err(ApiError::BadRequest(
            "The webhook payment amounts are invalid.".into(),
        ));
    }
    let (amount_local, exchange_rate) = if method == "qr_bcb" {
        let rate = match exchange_rate {
            Some(rate) => rate,
            None => selected_exchange_rate(state, "openbcb_exchange_rate", None).await?,
        };
        (
            Some(amount_local.unwrap_or_else(|| round_money(amount_usd * rate))),
            Some(rate),
        )
    } else {
        (amount_local, exchange_rate)
    };
    let local_currency = if method == "qr_bcb" {
        Some("BOB".to_owned())
    } else {
        None
    };
    let pending = sqlx::query(
        "SELECT id, amount_local FROM payments WHERE project_id = $1 AND contract_id = $2 AND method = $3 \
         AND status = 'pending' AND provider_transaction_id IS NULL \
         ORDER BY created_at DESC, id DESC LIMIT 1 FOR UPDATE",
    )
    .bind(project_id)
    .bind(contract_id)
    .bind(method)
    .fetch_optional(&mut *tx)
    .await?;
    let paid_at = (status == "confirmed").then_some(Utc::now().naive_utc());
    let row = if let Some(pending) = pending {
        let pending_id: i64 = pending.get("id");
        let pending_amount_local: Option<Decimal> = pending.get("amount_local");
        if amount_local
            .zip(pending_amount_local)
            .is_some_and(|(reported, expected)| (reported - expected).abs() > Decimal::new(1, 2))
        {
            return Err(ApiError::BadRequest(
                "The webhook local amount does not match the initiated payment.".into(),
            ));
        }
        sqlx::query(
            "UPDATE payments SET status = $1, provider_transaction_id = $2, \
             webhook_signature_verified = TRUE, paid_at = $3, \
             amount_local = COALESCE($4, amount_local), \
             exchange_rate_used = COALESCE($5, exchange_rate_used), updated_at = now() \
             WHERE id = $6 AND provider_transaction_id IS NULL \
             RETURNING id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
             exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
             webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
             is_test, created_at, updated_at",
        )
        .bind(status)
        .bind(&transaction_id)
        .bind(paid_at)
        .bind(amount_local)
        .bind(exchange_rate)
        .bind(pending_id)
        .fetch_optional(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "INSERT INTO payments (project_id, contract_id, amount_usd, method, local_currency, \
             amount_local, exchange_rate_used, provider_transaction_id, \
             webhook_signature_verified, status, paid_at, is_test) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, TRUE, $9, $10, $11) \
             ON CONFLICT (provider_transaction_id) DO NOTHING \
             RETURNING id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
             exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
             webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
             is_test, created_at, updated_at",
        )
        .bind(project_id)
        .bind(contract_id)
        .bind(amount_usd)
        .bind(method)
        .bind(local_currency)
        .bind(amount_local)
        .bind(exchange_rate)
        .bind(&transaction_id)
        .bind(status)
        .bind(paid_at)
        .bind(is_test)
        .fetch_optional(&mut *tx)
        .await?
    };
    if let Some(row) = row {
        tx.commit().await?;
        return Ok(Json(
            json!({"data": payment_value(row), "duplicate": false}),
        ));
    }
    tx.rollback().await?;
    let existing = sqlx::query(
        "SELECT id, project_id, contract_id, amount_usd, method, local_currency, amount_local, \
         exchange_rate_used, exchange_rate_overridden_by_admin_id, provider_transaction_id, \
         webhook_signature_verified, status, proof_media_id, confirmed_by_admin_id, paid_at, \
         is_test, created_at, updated_at FROM payments WHERE provider_transaction_id = $1",
    )
    .bind(&transaction_id)
    .fetch_one(&state.db)
    .await?;
    Ok(Json(
        json!({"data": payment_value(existing), "duplicate": true}),
    ))
}

struct WebhookFields {
    transaction_id: String,
    project_id: i64,
    requested_contract_id: Option<i64>,
    event: String,
    amount_local: Option<Decimal>,
    exchange_rate: Option<Decimal>,
    reported_amount: Option<Decimal>,
}

fn webhook_fields(method: &str, payload: &Value) -> Result<WebhookFields, ApiError> {
    let resource = &payload["resource"];
    let biz_data = if payload["bizData"].is_object() {
        &payload["bizData"]
    } else {
        payload
    };
    let (transaction_id, project_id, contract_id, event, local, rate, reported_amount) =
        match method {
            "paypal" => (
                first_string(&[
                    &resource["id"],
                    &resource["custom_id"],
                    &payload["id"],
                    &resource["transactions"][0]["id"],
                ]),
                first_i64(&[&resource["project_id"], &payload["project_id"]]),
                first_i64(&[&resource["contract_id"], &payload["contract_id"]]),
                first_string(&[&payload["event_type"]]),
                None,
                None,
                first_decimal(&[&resource["amount"]["value"], &payload["amount_usd"]]),
            ),
            "binance_pay" => (
                first_string(&[
                    &biz_data["prepayId"],
                    &biz_data["merchantTradeNo"],
                    &payload["transaction_id"],
                ]),
                first_i64(&[&biz_data["project_id"], &payload["project_id"]]),
                first_i64(&[&biz_data["contract_id"], &payload["contract_id"]]),
                first_string(&[&biz_data["status"], &payload["event_type"]]),
                None,
                None,
                first_decimal(&[&biz_data["amount_usd"], &biz_data["totalFee"]]),
            ),
            "qr_bcb" => (
                first_string(&[&payload["transaction_id"]]),
                first_i64(&[&payload["project_id"]]),
                first_i64(&[&payload["contract_id"]]),
                first_string(&[&payload["event"], &payload["status"]]),
                first_decimal(&[&payload["amount_local"]]),
                first_decimal(&[&payload["exchange_rate"]]),
                first_decimal(&[&payload["amount_usd"]]),
            ),
            _ => {
                return Err(ApiError::BadRequest(
                    "The payment webhook provider is invalid.".into(),
                ));
            }
        };
    let project_id = project_id
        .ok_or_else(|| ApiError::BadRequest("The payment webhook is missing project_id.".into()))?;
    let event = event.ok_or_else(|| {
        ApiError::BadRequest("The payment webhook is missing its event status.".into())
    })?;
    Ok(WebhookFields {
        transaction_id: transaction_id.unwrap_or_default(),
        project_id,
        requested_contract_id: contract_id,
        event,
        amount_local: local,
        exchange_rate: rate,
        reported_amount,
    })
}

fn webhook_status(method: &str, event: &str) -> Result<&'static str, ApiError> {
    let status = match method {
        "paypal" => match event {
            "PAYMENT.SALE.COMPLETED" | "PAYMENT.CAPTURE.COMPLETED" => "confirmed",
            "PAYMENT.SALE.DENIED"
            | "PAYMENT.CAPTURE.DENIED"
            | "PAYMENT.SALE.REFUNDED"
            | "CHECKOUT.ORDER.DECLINED" => "rejected",
            _ => {
                return Err(ApiError::BadRequest(
                    "Unsupported PayPal payment event.".into(),
                ));
            }
        },
        "binance_pay" => match event {
            "PAY_SUCCESS" | "PAY_COMPLETED" | "completed" | "success" => "confirmed",
            "PAY_FAIL" | "PAY_CANCELED" | "PAY_FAILED" | "failed" | "denied" | "rejected" => {
                "rejected"
            }
            _ => {
                return Err(ApiError::BadRequest(
                    "Unsupported Binance Pay payment event.".into(),
                ));
            }
        },
        "qr_bcb" => match event {
            "completed" | "success" | "confirmed" | "paid" => "confirmed",
            "failed" | "denied" | "rejected" | "cancelled" => "rejected",
            _ => {
                return Err(ApiError::BadRequest(
                    "Unsupported OpenBCB payment event.".into(),
                ));
            }
        },
        _ => {
            return Err(ApiError::BadRequest(
                "The payment webhook provider is invalid.".into(),
            ));
        }
    };
    Ok(status)
}

fn first_string(values: &[&Value]) -> Option<String> {
    values
        .iter()
        .filter_map(|value| value.as_str())
        .find(|value| !value.trim().is_empty())
        .map(str::to_owned)
}

fn first_i64(values: &[&Value]) -> Option<i64> {
    values.iter().find_map(|value| {
        value
            .as_i64()
            .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
    })
}

fn first_decimal(values: &[&Value]) -> Option<Decimal> {
    values.iter().find_map(|value| snapshot_decimal(value))
}

fn header_text<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    headers.get(key)?.to_str().ok()
}

fn valid_hmac_sha256(secret: &[u8], message: &[u8], signature: &str) -> bool {
    let Some(signature) = decode_hex(signature) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return false;
    };
    mac.update(message);
    mac.verify_slice(&signature).is_ok()
}

fn valid_hmac_sha512(secret: &[u8], message: &[u8], signature: &str) -> bool {
    let Some(signature) = decode_hex(signature) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha512>::new_from_slice(secret) else {
        return false;
    };
    mac.update(message);
    mac.verify_slice(&signature).is_ok()
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    if value.is_empty() || !value.len().is_multiple_of(2) {
        return None;
    }
    value
        .as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let high = hex_nibble(pair[0])?;
            let low = hex_nibble(pair[1])?;
            Some((high << 4) | low)
        })
        .collect()
}

fn hex_nibble(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn crc32(payload: &[u8]) -> u32 {
    let mut crc = !0_u32;
    for byte in payload {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb8_8320 & 0_u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

async fn selected_exchange_rate(
    state: &AppState,
    key: &str,
    override_rate: Option<Decimal>,
) -> Result<Decimal, ApiError> {
    if let Some(rate) = override_rate {
        return Ok(rate);
    }
    let rate = setting(state, key)
        .await?
        .and_then(|value| Decimal::from_str(&value).ok())
        .unwrap_or(DEFAULT_EXCHANGE_RATE);
    if rate <= Decimal::ZERO || rate > Decimal::new(100_000, 0) {
        return Err(ApiError::Unavailable(
            "payment exchange-rate settings are invalid",
        ));
    }
    Ok(rate)
}

async fn setting(state: &AppState, key: &str) -> Result<Option<String>, ApiError> {
    sqlx::query_scalar("SELECT value FROM settings WHERE key = $1")
        .bind(key)
        .fetch_optional(&state.db)
        .await
        .map_err(ApiError::from)
}

struct ProviderInstructionInput<'a> {
    payment_id: i64,
    project_id: i64,
    method: &'a str,
    amount_usd: Decimal,
    local_currency: Option<String>,
    amount_local: Option<Decimal>,
    exchange_rate: Option<Decimal>,
}

async fn provider_instructions(
    state: &AppState,
    input: ProviderInstructionInput<'_>,
) -> Result<Value, ApiError> {
    let ProviderInstructionInput {
        payment_id,
        project_id,
        method,
        amount_usd,
        local_currency,
        amount_local,
        exchange_rate,
    } = input;
    let expires_at = (Utc::now() + chrono::Duration::hours(24)).to_rfc3339();
    Ok(match method {
        "qr_bcb" => json!({
            "qr_code_url": format!("https://mock-openbcb.bcb.gob.bo/qr/{payment_id}"),
            "amount_bob": amount_local.map(quotes::decimal_number),
            "amount_usd": quotes::decimal_number(amount_usd),
            "exchange_rate": exchange_rate.map(quotes::decimal_number),
            "expires_at": expires_at
        }),
        "binance_pay" => {
            let merchant_trade_no = format!("BINANCE_{project_id}_{payment_id}");
            json!({
                "checkout_url": format!("https://mock.binance-pay.com/checkout?merchantTradeNo={merchant_trade_no}"),
                "merchant_trade_no": merchant_trade_no,
                "amount_usd": quotes::decimal_number(amount_usd),
                "expires_at": expires_at
            })
        }
        "paypal" => {
            let invoice_id = format!("PAYPAL_{project_id}_{payment_id}");
            json!({
                "checkout_url": format!("https://mock.paypal.com/checkout?invoiceId={invoice_id}"),
                "invoice_id": invoice_id,
                "amount_usd": quotes::decimal_number(amount_usd),
                "expires_at": expires_at
            })
        }
        "bank_transfer" => {
            let mut account_details = serde_json::Map::new();
            for (response_key, setting_key, fallback) in [
                ("bank_name", "bank_name", "Banco Nacional de Bolivia"),
                ("account_holder", "bank_account_holder", "Account holder"),
                ("account_number", "bank_account_number", "****1234"),
                ("account_type", "bank_account_type", "Savings"),
                ("routing_number", "bank_routing_number", ""),
            ] {
                account_details.insert(
                    response_key.into(),
                    Value::String(
                        setting(state, setting_key)
                            .await?
                            .unwrap_or(fallback.into()),
                    ),
                );
            }
            json!({
                "instructions": setting(state, "bank_transfer_instructions").await?
                    .unwrap_or_else(|| "Please transfer the amount to the account below.".into()),
                "account_details": Value::Object(account_details),
                "amount_usd": quotes::decimal_number(amount_usd),
                "local_currency": local_currency,
                "amount_local": amount_local.map(quotes::decimal_number),
                "reference": format!("TRF_{project_id}_{payment_id}")
            })
        }
        _ => {
            return Err(ApiError::BadRequest(
                "The payment method is invalid.".into(),
            ));
        }
    })
}

async fn is_admin_role(state: &AppState, user_id: i64) -> Result<bool, ApiError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM model_has_roles mr JOIN roles r ON r.id = mr.role_id \
         WHERE mr.model_id = $1 AND mr.model_type = 'App\\Models\\User' \
         AND r.name = 'admin' AND r.guard_name = 'web')",
    )
    .bind(user_id)
    .fetch_one(&state.db)
    .await
    .map_err(ApiError::from)
}

fn snapshot_decimal(value: &Value) -> Option<Decimal> {
    let encoded = match value {
        Value::Number(number) => number.to_string(),
        Value::String(string) => string.clone(),
        _ => return None,
    };
    Decimal::from_str(&encoded).ok()
}

fn validate_proof_file(filename: &str, bytes: &[u8]) -> Result<(String, String), ApiError> {
    if bytes.is_empty() || bytes.len() > MAX_PROOF_BYTES {
        return Err(ApiError::BadRequest(
            "The payment proof must contain 1 byte to 10 MB.".into(),
        ));
    }
    let basename = filename.rsplit(['/', '\\']).next().unwrap_or_default();
    let sanitized = basename
        .chars()
        .take(200)
        .map(|character| {
            if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                character
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_start_matches('.')
        .to_owned();
    let extension = sanitized.rsplit_once('.').map(|(_, extension)| extension);
    let (mime_type, signature_valid) = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("jpg" | "jpeg") => ("image/jpeg", bytes.starts_with(&[0xff, 0xd8, 0xff])),
        Some("png") => ("image/png", bytes.starts_with(b"\x89PNG\r\n\x1a\n")),
        Some("gif") => (
            "image/gif",
            bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        ),
        Some("webp") => (
            "image/webp",
            bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP",
        ),
        Some("pdf") => ("application/pdf", bytes.starts_with(b"%PDF-")),
        _ => {
            return Err(ApiError::BadRequest(
                "The proof must be a JPG, PNG, GIF, PDF, or WebP file.".into(),
            ));
        }
    };
    if !signature_valid || sanitized.is_empty() {
        return Err(ApiError::BadRequest(
            "The uploaded payment proof file is invalid.".into(),
        ));
    }
    Ok((sanitized, mime_type.to_owned()))
}

fn round_money(value: Decimal) -> Decimal {
    value.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

fn payment_value(row: sqlx::postgres::PgRow) -> Value {
    let decimal = |column: &str| {
        row.try_get::<Option<Decimal>, _>(column)
            .ok()
            .flatten()
            .map(quotes::decimal_number)
    };
    json!({
        "id": row.get::<i64, _>("id"),
        "project_id": row.get::<i64, _>("project_id"),
        "contract_id": row.get::<Option<i64>, _>("contract_id"),
        "amount_usd": quotes::decimal_number(row.get("amount_usd")),
        "method": row.get::<String, _>("method"),
        "local_currency": row.get::<Option<String>, _>("local_currency"),
        "amount_local": decimal("amount_local"),
        "exchange_rate_used": decimal("exchange_rate_used"),
        "exchange_rate_overridden_by_admin_id": row.get::<Option<i64>, _>("exchange_rate_overridden_by_admin_id"),
        "provider_transaction_id": row.get::<Option<String>, _>("provider_transaction_id"),
        "webhook_signature_verified": row.get::<bool, _>("webhook_signature_verified"),
        "status": row.get::<String, _>("status"),
        "proof_media_id": row.get::<Option<i64>, _>("proof_media_id"),
        "confirmed_by_admin_id": row.get::<Option<i64>, _>("confirmed_by_admin_id"),
        "paid_at": row.get::<Option<chrono::NaiveDateTime>, _>("paid_at"),
        "is_test": row.get::<bool, _>("is_test"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    })
}

#[cfg(test)]
mod tests {
    use axum::http::{HeaderMap, HeaderValue};

    use super::{
        Hmac, KeyInit, Mac, Sha256, Sha512, crc32, valid_hmac_sha256, valid_hmac_sha512,
        verify_paypal_hmac, webhook_status,
    };

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn signature_sha256(secret: &[u8], message: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
        mac.update(message);
        hex(&mac.finalize().into_bytes())
    }

    fn signature_sha512(secret: &[u8], message: &[u8]) -> String {
        let mut mac = Hmac::<Sha512>::new_from_slice(secret).unwrap();
        mac.update(message);
        hex(&mac.finalize().into_bytes())
    }

    #[test]
    fn verifies_openbcb_and_binance_signatures_and_rejects_tampering() {
        let message = b"signed payment event";
        let sha256 = signature_sha256(b"openbcb secret", message);
        let sha512 = signature_sha512(b"binance secret", message);
        assert!(valid_hmac_sha256(b"openbcb secret", message, &sha256));
        assert!(valid_hmac_sha512(b"binance secret", message, &sha512));
        assert!(!valid_hmac_sha256(b"openbcb secret", b"changed", &sha256));
        assert!(!valid_hmac_sha512(b"binance secret", message, "not-hex"));
    }

    #[test]
    fn verifies_the_local_paypal_transmission_signature() {
        let body = br#"{"event_type":"PAYMENT.CAPTURE.COMPLETED"}"#;
        let webhook_id = "local-webhook";
        let signed = format!(
            "transmission-1|2026-08-06T12:00:00Z|{webhook_id}|{}",
            crc32(body)
        );
        let signature = signature_sha256(b"paypal test secret", signed.as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            "paypal-transmission-id",
            HeaderValue::from_static("transmission-1"),
        );
        headers.insert(
            "paypal-transmission-time",
            HeaderValue::from_static("2026-08-06T12:00:00Z"),
        );
        headers.insert(
            "paypal-cert-url",
            HeaderValue::from_static("https://api-m.sandbox.paypal.com/cert"),
        );
        headers.insert(
            "paypal-auth-algo",
            HeaderValue::from_static("SHA256withRSA"),
        );
        headers.insert(
            "paypal-transmission-sig",
            HeaderValue::from_str(&signature).unwrap(),
        );
        assert!(verify_paypal_hmac(&headers, body, webhook_id, "paypal test secret").is_ok());
        assert!(
            verify_paypal_hmac(&headers, b"changed", webhook_id, "paypal test secret").is_err()
        );
    }

    #[test]
    fn payment_status_maps_only_known_success_and_failure_events() {
        assert_eq!(
            webhook_status("paypal", "PAYMENT.CAPTURE.COMPLETED").unwrap(),
            "confirmed"
        );
        assert_eq!(
            webhook_status("paypal", "PAYMENT.CAPTURE.DENIED").unwrap(),
            "rejected"
        );
        assert!(webhook_status("paypal", "PAYMENT.AUTHORIZATION.CREATED").is_err());
        assert_eq!(
            webhook_status("binance_pay", "PAY_FAILED").unwrap(),
            "rejected"
        );
        assert_eq!(webhook_status("qr_bcb", "paid").unwrap(), "confirmed");
        assert!(webhook_status("qr_bcb", "unknown").is_err());
    }

    #[test]
    fn crc32_matches_the_standard_check_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }
}
