use std::str::FromStr;

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use chrono::Utc;
use rust_decimal::{Decimal, RoundingStrategy};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth, quotes};

const DEFAULT_EXCHANGE_RATE: Decimal = Decimal::from_parts(686, 0, 0, false, 2);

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
    let current = sqlx::query("SELECT method, status FROM payments WHERE id = $1 FOR UPDATE")
        .bind(payment_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::NotFound("Payment not found.".into()))?;
    let method: String = current.get("method");
    let status: String = current.get("status");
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
    let row = sqlx::query(
        "UPDATE payments SET status = 'confirmed', confirmed_by_admin_id = $1, paid_at = now(), \
         exchange_rate_used = COALESCE($2, exchange_rate_used), \
         exchange_rate_overridden_by_admin_id = CASE WHEN $2 IS NULL \
             THEN exchange_rate_overridden_by_admin_id ELSE $1 END, updated_at = now() \
         WHERE id = $3 RETURNING id, project_id, contract_id, amount_usd, method, local_currency, \
         amount_local, exchange_rate_used, exchange_rate_overridden_by_admin_id, \
         provider_transaction_id, webhook_signature_verified, status, proof_media_id, \
         confirmed_by_admin_id, paid_at, is_test, created_at, updated_at",
    )
    .bind(admin.user_id)
    .bind(request.exchange_rate_override)
    .bind(payment_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"data": payment_value(row)})))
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
