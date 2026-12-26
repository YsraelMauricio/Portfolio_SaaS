use std::env;

use aes::Aes256;
use argon2::{
    Argon2, PasswordHash, PasswordHasher, PasswordVerifier,
    password_hash::{SaltString, rand_core::OsRng},
};
use axum::{
    Json,
    extract::{ConnectInfo, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use cbc::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit, block_padding::Pkcs7};
use chrono::{Duration, NaiveDateTime, Utc};
use hmac::{Hmac, KeyInit, Mac};
use redis::Script;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Row};
use std::net::SocketAddr;
use subtle::ConstantTimeEq;
use totp_rs::{Builder, Secret};

use crate::{ApiError, AppState};

const SESSION_COOKIE: &str = "portfolio_session";
const CSRF_COOKIE: &str = "XSRF-TOKEN";
const CSRF_HEADER: &str = "x-xsrf-token";
const LARAVEL_USER_TYPE: &str = "App\\Models\\User";
const LOGIN_LIMIT: i64 = 5;
const LOGIN_WINDOW_SECONDS: i64 = 60;
const TOTP_FAILURE_LIMIT: i64 = 5;
const TOTP_FAILURE_WINDOW_SECONDS: i64 = 600;
const TOTP_ISSUER: &str = "Portfolio SaaS";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TwoFactorVerifyRequest {
    code: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterRequest {
    name: String,
    email: String,
    password: String,
    password_confirmation: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoginRequest {
    email: String,
    password: String,
}

#[derive(Debug, Serialize)]
struct UserResponse {
    id: i64,
    name: String,
    email: String,
    preferred_locale: String,
    two_factor_enabled: bool,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
    roles: Vec<String>,
}

#[derive(Debug, FromRow)]
struct UserRow {
    id: i64,
    name: String,
    email: String,
    password: Option<String>,
    preferred_locale: String,
    two_factor_enabled: bool,
    created_at: NaiveDateTime,
    updated_at: NaiveDateTime,
}

#[derive(Debug, FromRow)]
pub(crate) struct SessionRow {
    pub(crate) user_id: i64,
    pub(crate) csrf_hash: Vec<u8>,
}

#[derive(Debug, FromRow)]
pub(crate) struct AdminSession {
    pub(crate) user_id: i64,
    pub(crate) csrf_hash: Vec<u8>,
}

pub(crate) async fn csrf_cookie(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let csrf_token = random_token()?;
    if let Some(session_token) = cookie_value(&headers, SESSION_COOKIE)
        && valid_token(&session_token)
    {
        sqlx::query(
            "UPDATE browser_sessions SET csrf_hash = $1 WHERE token_hash = $2 AND expires_at > now()",
        )
        .bind(Sha256::digest(csrf_token.as_bytes()).to_vec())
        .bind(hash_token(&session_token))
        .execute(&state.db)
        .await?;
    }
    let mut response = StatusCode::NO_CONTENT.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(CSRF_COOKIE, &csrf_token, false, None)?,
    );
    Ok(response)
}

pub(crate) async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<RegisterRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    verify_pre_auth_csrf(&state, &headers).await?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The registration request is invalid.".to_owned()))?;
    let name = request.name.trim().to_owned();
    let email = normalize_email(&request.email);
    validate_registration(
        &name,
        &email,
        &request.password,
        &request.password_confirmation,
    )?;
    let email_taken: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM users WHERE lower(email) = $1)")
            .bind(&email)
            .fetch_one(&state.db)
            .await?;
    if email_taken {
        return Err(ApiError::Conflict(
            "An account with this email already exists.".into(),
        ));
    }

    let password = request.password;
    let password_hash = hash_password(password).await?;
    let mut tx = state.db.begin().await?;
    let inserted = sqlx::query(
        "INSERT INTO users (name, email, password, preferred_locale, two_factor_enabled) \
         VALUES ($1, $2, $3, 'en', FALSE) RETURNING id",
    )
    .bind(&name)
    .bind(&email)
    .bind(&password_hash)
    .fetch_one(&mut *tx)
    .await;
    let user_id: i64 = match inserted {
        Ok(row) => row.get("id"),
        Err(error) if is_unique_violation(&error) => {
            return Err(ApiError::Conflict(
                "An account with this email already exists.".into(),
            ));
        }
        Err(error) => return Err(error.into()),
    };
    assign_client_role(&mut tx, user_id).await?;
    let csrf_token = csrf_pair(&headers)?;
    let session_token = create_session(&mut tx, user_id, &csrf_token, &headers).await?;
    tx.commit().await?;

    let user = user_response(&state, user_id).await?;
    let response = (StatusCode::CREATED, Json(json!({"data": {"user": user}}))).into_response();
    with_session_cookies(response, &session_token, &csrf_token)
}

pub(crate) async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    peer: ConnectInfo<SocketAddr>,
    request: Result<Json<LoginRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    apply_login_rate_limit(&state, &headers, peer.0).await?;
    verify_pre_auth_csrf(&state, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The login request is invalid.".to_owned()))?;
    let email = normalize_email(&request.email);
    if !valid_email(&email) || request.password.is_empty() || request.password.len() > 1024 {
        return Err(ApiError::BadRequest("Invalid credentials".into()));
    }

    let row = sqlx::query_as::<_, UserRow>(
        "SELECT id, name, email, password, preferred_locale, two_factor_enabled, created_at, updated_at \
         FROM users WHERE lower(email) = $1 AND deleted_at IS NULL",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?;
    let Some(row) = row else {
        burn_password_verification(request.password).await?;
        return Err(ApiError::BadRequest("Invalid credentials".into()));
    };
    let Some(existing_hash) = row.password.clone() else {
        burn_password_verification(request.password).await?;
        return Err(ApiError::BadRequest("Invalid credentials".into()));
    };
    let Some(upgrade_hash) = verify_password(request.password, existing_hash).await? else {
        return Err(ApiError::BadRequest("Invalid credentials".into()));
    };

    let csrf_token = csrf_pair(&headers)?;
    let mut tx = state.db.begin().await?;
    if let Some(upgrade_hash) = upgrade_hash {
        sqlx::query("UPDATE users SET password = $1, updated_at = now() WHERE id = $2")
            .bind(upgrade_hash)
            .bind(row.id)
            .execute(&mut *tx)
            .await?;
    }
    let session_token = create_session(&mut tx, row.id, &csrf_token, &headers).await?;
    tx.commit().await?;

    let user = user_response(&state, row.id).await?;
    with_session_cookies(
        (StatusCode::OK, Json(json!({"data": {"user": user}}))).into_response(),
        &session_token,
        &csrf_token,
    )
}

pub(crate) async fn user(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    let user = user_response(&state, session.user_id).await?;
    let mut response = Json(json!({"data": user})).into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn enable_two_factor(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    verify_session_csrf(&headers, &session)?;
    require_admin_identity(&state, session.user_id).await?;
    let enabled: bool = sqlx::query_scalar(
        "SELECT two_factor_enabled FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(session.user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    if enabled {
        return Err(ApiError::Conflict(
            "Two-factor authentication is already enabled.".into(),
        ));
    }

    let email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(session.user_id)
        .fetch_one(&state.db)
        .await?;
    let totp = Builder::new()
        .with_secret(Secret::generate())
        .with_issuer(Some(TOTP_ISSUER))
        .with_account_name(email.as_str())
        .build()
        .map_err(|_| ApiError::Unavailable("TOTP setup is unavailable"))?;
    let secret = totp.secret().to_base32();
    let encrypted = encrypt_totp_secret(&secret)?;
    let qr_code_url = totp
        .to_url()
        .map_err(|_| ApiError::Unavailable("TOTP setup is unavailable"))?;
    sqlx::query(
        "UPDATE users SET two_factor_secret = $1, two_factor_enabled = FALSE, updated_at = now() \
         WHERE id = $2",
    )
    .bind(encrypted)
    .bind(session.user_id)
    .execute(&state.db)
    .await?;

    Ok(Json(
        json!({"data": {"secret": secret, "qr_code_url": qr_code_url}}),
    ))
}

pub(crate) async fn verify_two_factor(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<TwoFactorVerifyRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    verify_session_csrf(&headers, &session)?;
    require_admin_identity(&state, session.user_id).await?;
    ensure_totp_not_locked(&state, session.user_id).await?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The 2FA verification request is invalid.".into()))?;
    if request.code.len() != 6 || !request.code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ApiError::BadRequest("The provided code is invalid.".into()));
    }
    let encrypted: Option<String> = sqlx::query_scalar(
        "SELECT two_factor_secret FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(session.user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    let encrypted = encrypted.ok_or_else(|| {
        ApiError::BadRequest("2FA setup has not been started. Request a secret first.".into())
    })?;
    let secret = decrypt_totp_secret(&encrypted)?;
    let totp = Builder::new()
        .with_secret(
            Secret::try_from_base32(&secret)
                .map_err(|_| ApiError::Unavailable("TOTP setup is unavailable"))?,
        )
        .build()
        .map_err(|_| ApiError::Unavailable("TOTP setup is unavailable"))?;
    if totp.check_current(&request.code).is_none() {
        let count = record_totp_failure(&state, session.user_id).await?;
        if count >= TOTP_FAILURE_LIMIT {
            return Err(ApiError::TooManyRequests);
        }
        return Err(ApiError::BadRequest("The provided code is invalid.".into()));
    }

    if !clear_totp_failures_if_unlocked(&state, session.user_id).await? {
        return Err(ApiError::TooManyRequests);
    }

    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE users SET two_factor_enabled = TRUE, updated_at = now() WHERE id = $1")
        .bind(session.user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "UPDATE browser_sessions SET two_factor_verified_at = now() \
         WHERE token_hash = $1 AND expires_at > now()",
    )
    .bind(hash_token(
        &cookie_value(&headers, SESSION_COOKIE).ok_or(ApiError::Unauthorized)?,
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Json(
        json!({"data": {"message": "2FA has been enabled successfully."}}),
    ))
}

async fn ensure_totp_not_locked(state: &AppState, user_id: i64) -> Result<(), ApiError> {
    let mut connection = state
        .redis
        .clone()
        .ok_or(ApiError::Unavailable("2FA rate limiter is not configured"))?;
    let count: i64 = Script::new("return tonumber(redis.call('GET', KEYS[1]) or '0')")
        .key(totp_failure_key(user_id))
        .invoke_async(&mut connection)
        .await
        .map_err(|_| ApiError::Unavailable("2FA rate limiter is unavailable"))?;
    if count >= TOTP_FAILURE_LIMIT {
        return Err(ApiError::TooManyRequests);
    }
    Ok(())
}

async fn record_totp_failure(state: &AppState, user_id: i64) -> Result<i64, ApiError> {
    let mut connection = state
        .redis
        .clone()
        .ok_or(ApiError::Unavailable("2FA rate limiter is not configured"))?;
    Script::new(
        "local count = redis.call('INCR', KEYS[1]); \
         if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[1]); end; \
         return count",
    )
    .key(totp_failure_key(user_id))
    .arg(TOTP_FAILURE_WINDOW_SECONDS)
    .invoke_async(&mut connection)
    .await
    .map_err(|_| ApiError::Unavailable("2FA rate limiter is unavailable"))
}

async fn clear_totp_failures_if_unlocked(state: &AppState, user_id: i64) -> Result<bool, ApiError> {
    let mut connection = state
        .redis
        .clone()
        .ok_or(ApiError::Unavailable("2FA rate limiter is not configured"))?;
    let cleared: i64 = Script::new(
        "local count = tonumber(redis.call('GET', KEYS[1]) or '0'); \
         if count >= tonumber(ARGV[1]) then return 0 end; \
         redis.call('DEL', KEYS[1]); \
         return 1",
    )
    .key(totp_failure_key(user_id))
    .arg(TOTP_FAILURE_LIMIT)
    .invoke_async(&mut connection)
    .await
    .map_err(|_| ApiError::Unavailable("2FA rate limiter is unavailable"))?;
    Ok(cleared == 1)
}

fn totp_failure_key(user_id: i64) -> String {
    format!("rate:auth:2fa:verify:{user_id}")
}

async fn require_admin_identity(state: &AppState, user_id: i64) -> Result<(), ApiError> {
    let is_admin: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM model_has_roles mr \
         JOIN roles r ON r.id = mr.role_id \
         JOIN users u ON u.id = mr.model_id \
         WHERE mr.model_type = $1 AND mr.model_id = $2 AND r.name = 'admin' \
         AND r.guard_name = 'web' AND u.deleted_at IS NULL)",
    )
    .bind(LARAVEL_USER_TYPE)
    .bind(user_id)
    .fetch_one(&state.db)
    .await?;
    if !is_admin {
        return Err(ApiError::Forbidden(
            "Administrator access is required.".into(),
        ));
    }
    Ok(())
}

fn app_key() -> Result<[u8; 32], ApiError> {
    if env::var("APP_CIPHER").is_ok_and(|cipher| cipher != "AES-256-CBC") {
        return Err(ApiError::Unavailable("TOTP encryption is not configured"));
    }
    let raw = env::var("APP_KEY")
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or(ApiError::Unavailable("TOTP encryption is not configured"))?;
    let decoded = if let Some(encoded) = raw.strip_prefix("base64:") {
        STANDARD.decode(encoded).ok()
    } else {
        Some(raw.into_bytes())
    }
    .ok_or(ApiError::Unavailable("TOTP encryption is not configured"))?;
    decoded
        .try_into()
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not configured"))
}

// Laravel's encrypted cast stores base64(JSON{iv,value,mac,tag}), with AES-256-CBC
// and HMAC-SHA256 over the base64 IV and ciphertext. Keeping this wire format
// lets existing encrypted two_factor_secret values survive the backend cutover.
fn encrypt_totp_secret(secret: &str) -> Result<String, ApiError> {
    encrypt_totp_secret_with_key(secret, &app_key()?)
}

fn encrypt_totp_secret_with_key(secret: &str, key: &[u8; 32]) -> Result<String, ApiError> {
    let mut iv = [0_u8; 16];
    getrandom::fill(&mut iv)
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not available"))?;
    let iv_encoded = STANDARD.encode(iv);
    let ciphertext = cbc::Encryptor::<Aes256>::new_from_slices(key, &iv)
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not configured"))?
        .encrypt_padded_vec_mut::<Pkcs7>(secret.as_bytes());
    let value = STANDARD.encode(ciphertext);
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not configured"))?;
    mac.update(iv_encoded.as_bytes());
    mac.update(value.as_bytes());
    let mac = mac.finalize().into_bytes();
    let mac = mac
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let payload = json!({"iv": iv_encoded, "value": value, "mac": mac, "tag": ""});
    Ok(STANDARD.encode(
        serde_json::to_vec(&payload)
            .map_err(|_| ApiError::Unavailable("TOTP encryption is not available"))?,
    ))
}

fn decrypt_totp_secret(encrypted: &str) -> Result<String, ApiError> {
    decrypt_totp_secret_with_key(encrypted, &app_key()?)
}

fn decrypt_totp_secret_with_key(encrypted: &str, key: &[u8; 32]) -> Result<String, ApiError> {
    let payload = STANDARD
        .decode(encrypted)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .ok_or(ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let iv_encoded = payload["iv"]
        .as_str()
        .ok_or(ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let value = payload["value"]
        .as_str()
        .ok_or(ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let supplied_mac = payload["mac"]
        .as_str()
        .ok_or(ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let mut mac = Hmac::<Sha256>::new_from_slice(key)
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not configured"))?;
    mac.update(iv_encoded.as_bytes());
    mac.update(value.as_bytes());
    let expected_mac = mac.finalize().into_bytes();
    let expected_mac = expected_mac
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if supplied_mac.len() != expected_mac.len()
        || supplied_mac
            .as_bytes()
            .ct_eq(expected_mac.as_bytes())
            .unwrap_u8()
            != 1
    {
        return Err(ApiError::Unavailable(
            "Stored TOTP secret cannot be decrypted",
        ));
    }
    let iv = STANDARD
        .decode(iv_encoded)
        .ok()
        .and_then(|iv| <[u8; 16]>::try_from(iv).ok())
        .ok_or(ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let ciphertext = STANDARD
        .decode(value)
        .map_err(|_| ApiError::Unavailable("Stored TOTP secret is not readable"))?;
    let plaintext = cbc::Decryptor::<Aes256>::new_from_slices(key, &iv)
        .map_err(|_| ApiError::Unavailable("TOTP encryption is not configured"))?
        .decrypt_padded_vec_mut::<Pkcs7>(&ciphertext)
        .map_err(|_| ApiError::Unavailable("Stored TOTP secret cannot be decrypted"))?;
    String::from_utf8(plaintext)
        .map_err(|_| ApiError::Unavailable("Stored TOTP secret is not readable"))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeleteAccountRequest {
    exit_survey_reason: Option<String>,
}

pub(crate) async fn delete_account(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Option<Json<DeleteAccountRequest>>,
) -> Result<Response, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    verify_session_csrf(&headers, &session)?;
    let reason = request.and_then(|Json(request)| request.exit_survey_reason);
    if reason
        .as_ref()
        .is_some_and(|reason| reason.chars().count() > 1000)
    {
        return Err(ApiError::BadRequest(
            "The exit survey response may not exceed 1000 characters.".into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE users SET deleted_at = now(), \
         exit_survey_reason = COALESCE(NULLIF($1, ''), exit_survey_reason), updated_at = now() \
         WHERE id = $2 AND deleted_at IS NULL",
    )
    .bind(reason)
    .bind(session.user_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM browser_sessions WHERE user_id = $1")
        .bind(session.user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut response =
        Json(json!({"data": {"message": "Account scheduled for deletion"}})).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(SESSION_COOKIE, "", true, Some(0))?,
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(CSRF_COOKIE, "", false, Some(0))?,
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn export_account(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    let user = sqlx::query(
        "SELECT id, name, email, preferred_locale, two_factor_enabled, created_at, updated_at \
         FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(session.user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    let roles = sqlx::query_scalar::<_, String>(
        "SELECT r.name FROM roles r JOIN model_has_roles mr ON mr.role_id = r.id \
         WHERE mr.model_id = $1 AND mr.model_type = $2 ORDER BY r.name",
    )
    .bind(session.user_id)
    .bind(LARAVEL_USER_TYPE)
    .fetch_all(&state.db)
    .await?;
    let quotes = sqlx::query(
        "SELECT id, user_id, product_type_id, estimated_price_min, estimated_price_max, \
         estimated_days_min, estimated_days_max, currency, status, is_test, locale, created_at, updated_at \
         FROM quotes WHERE user_id = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(session.user_id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| json!({
        "id": row.get::<i64, _>("id"),
        "user_id": row.get::<Option<i64>, _>("user_id"),
        "product_type_id": row.get::<i64, _>("product_type_id"),
        "estimated_price_min": row.get::<rust_decimal::Decimal, _>("estimated_price_min"),
        "estimated_price_max": row.get::<rust_decimal::Decimal, _>("estimated_price_max"),
        "estimated_days_min": row.get::<i32, _>("estimated_days_min"),
        "estimated_days_max": row.get::<i32, _>("estimated_days_max"),
        "currency": row.get::<String, _>("currency"),
        "status": row.get::<String, _>("status"),
        "is_test": row.get::<bool, _>("is_test"),
        "locale": row.get::<String, _>("locale"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    }))
    .collect::<Vec<_>>();
    let project_rows = sqlx::query(
        "SELECT id, quote_id, user_id, status, actual_start_date, confirmed_delivery_date, \
         actual_delivery_date, paused_days, scope_changed, is_test, created_at, updated_at \
         FROM projects WHERE user_id = $1 ORDER BY created_at DESC, id DESC",
    )
    .bind(session.user_id)
    .fetch_all(&state.db)
    .await?;
    let mut projects = Vec::with_capacity(project_rows.len());
    for project in project_rows {
        let project_id: i64 = project.get("id");
        let milestones = sqlx::query(
            "SELECT id, project_id, name, estimated_date, completed_date, sort_order, created_at, updated_at \
             FROM project_milestones WHERE project_id = $1 ORDER BY sort_order, id",
        )
        .bind(project_id)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|row| json!({
            "id": row.get::<i64, _>("id"),
            "project_id": row.get::<i64, _>("project_id"),
            "name": row.get::<String, _>("name"),
            "estimated_date": row.get::<chrono::NaiveDate, _>("estimated_date"),
            "completed_date": row.get::<Option<chrono::NaiveDate>, _>("completed_date"),
            "sort_order": row.get::<i32, _>("sort_order"),
            "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
            "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
        }))
        .collect::<Vec<_>>();
        let contracts = sqlx::query(
            "SELECT id, project_id, quote_snapshot, status, documenso_document_id, generated_at, \
             approved_by_admin_at, sent_at, signed_at, cancelled_at, pdf_media_id, is_test, created_at, updated_at \
             FROM contracts WHERE project_id = $1 ORDER BY created_at DESC, id DESC",
        )
        .bind(project_id)
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .map(|row| json!({
            "id": row.get::<i64, _>("id"),
            "project_id": row.get::<i64, _>("project_id"),
            "quote_snapshot": row.get::<Value, _>("quote_snapshot"),
            "status": row.get::<String, _>("status"),
            "documenso_document_id": row.get::<Option<String>, _>("documenso_document_id"),
            "generated_at": row.get::<Option<NaiveDateTime>, _>("generated_at"),
            "approved_by_admin_at": row.get::<Option<NaiveDateTime>, _>("approved_by_admin_at"),
            "sent_at": row.get::<Option<NaiveDateTime>, _>("sent_at"),
            "signed_at": row.get::<Option<NaiveDateTime>, _>("signed_at"),
            "cancelled_at": row.get::<Option<NaiveDateTime>, _>("cancelled_at"),
            "pdf_media_id": row.get::<Option<i64>, _>("pdf_media_id"),
            "is_test": row.get::<bool, _>("is_test"),
            "created_at": row.get::<NaiveDateTime, _>("created_at"),
            "updated_at": row.get::<NaiveDateTime, _>("updated_at")
        }))
        .collect::<Vec<_>>();
        projects.push(json!({
            "id": project_id,
            "quote_id": project.get::<Option<i64>, _>("quote_id"),
            "user_id": project.get::<i64, _>("user_id"),
            "status": project.get::<String, _>("status"),
            "actual_start_date": project.get::<Option<chrono::NaiveDate>, _>("actual_start_date"),
            "confirmed_delivery_date": project.get::<Option<chrono::NaiveDate>, _>("confirmed_delivery_date"),
            "actual_delivery_date": project.get::<Option<chrono::NaiveDate>, _>("actual_delivery_date"),
            "paused_days": project.get::<i32, _>("paused_days"),
            "scope_changed": project.get::<bool, _>("scope_changed"),
            "is_test": project.get::<bool, _>("is_test"),
            "created_at": project.get::<NaiveDateTime, _>("created_at"),
            "updated_at": project.get::<NaiveDateTime, _>("updated_at"),
            "milestones": milestones,
            "contracts": contracts
        }));
    }
    let user = json!({
        "id": user.get::<i64, _>("id"),
        "name": user.get::<String, _>("name"),
        "email": user.get::<String, _>("email"),
        "preferred_locale": user.get::<String, _>("preferred_locale"),
        "two_factor_enabled": user.get::<bool, _>("two_factor_enabled"),
        "created_at": user.get::<NaiveDateTime, _>("created_at"),
        "updated_at": user.get::<NaiveDateTime, _>("updated_at"),
        "roles": roles
    });
    let mut response =
        Json(json!({"data": {"user": user, "quotes": quotes, "projects": projects}}))
            .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

pub(crate) async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let session = authenticated_session(&state, &headers).await?;
    verify_session_csrf(&headers, &session)?;
    let token = cookie_value(&headers, SESSION_COOKIE).ok_or(ApiError::Unauthorized)?;
    sqlx::query("DELETE FROM browser_sessions WHERE token_hash = $1")
        .bind(hash_token(&token))
        .execute(&state.db)
        .await?;
    let mut response = Json(json!({"data": {"message": "Logged out"}})).into_response();
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(SESSION_COOKIE, "", true, Some(0))?,
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(CSRF_COOKIE, "", false, Some(0))?,
    );
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(response)
}

async fn apply_login_rate_limit(
    state: &AppState,
    headers: &HeaderMap,
    peer: SocketAddr,
) -> Result<(), ApiError> {
    let mut connection = state.redis.clone().ok_or(ApiError::Unavailable(
        "login rate limiter is not configured",
    ))?;
    let ip = crate::trusted_client_ip(headers, peer);
    let digest = Sha256::digest(ip.as_bytes());
    let digest_hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let count: i64 = Script::new(
        "local count = redis.call('INCR', KEYS[1]); \
         if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[1]); end; \
         return count",
    )
    .key(format!("rate:auth:login:{digest_hex}"))
    .arg(LOGIN_WINDOW_SECONDS)
    .invoke_async(&mut connection)
    .await
    .map_err(|_| ApiError::Unavailable("login rate limiter is unavailable"))?;
    if count > LOGIN_LIMIT {
        return Err(ApiError::TooManyRequests);
    }
    Ok(())
}

async fn verify_pre_auth_csrf(state: &AppState, headers: &HeaderMap) -> Result<String, ApiError> {
    let token = csrf_pair(headers)?;
    if let Some(session_token) = cookie_value(headers, SESSION_COOKIE)
        && let Some(session) = lookup_session(state, &session_token).await?
    {
        verify_session_csrf_value(&session.csrf_hash, &token)?;
    }
    Ok(token)
}

fn csrf_pair(headers: &HeaderMap) -> Result<String, ApiError> {
    let cookie = cookie_value(headers, CSRF_COOKIE).ok_or_else(csrf_error)?;
    let header = headers
        .get(CSRF_HEADER)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(csrf_error)?;
    if cookie.len() != 64
        || header.len() != 64
        || cookie.as_bytes().ct_eq(header.as_bytes()).unwrap_u8() != 1
    {
        return Err(csrf_error());
    }
    Ok(cookie)
}

pub(crate) async fn authenticated_session(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<SessionRow, ApiError> {
    let token = cookie_value(headers, SESSION_COOKIE).ok_or(ApiError::Unauthorized)?;
    let session = lookup_session(state, &token)
        .await?
        .ok_or(ApiError::Unauthorized)?;
    sqlx::query("UPDATE browser_sessions SET last_used_at = now() WHERE token_hash = $1")
        .bind(hash_token(&token))
        .execute(&state.db)
        .await?;
    Ok(session)
}

pub(crate) async fn require_admin_2fa(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AdminSession, ApiError> {
    let token = cookie_value(headers, SESSION_COOKIE).ok_or(ApiError::Unauthorized)?;
    let session = sqlx::query_as::<_, AdminSession>(
        "SELECT s.user_id, s.csrf_hash FROM browser_sessions s \
         JOIN users u ON u.id = s.user_id \
         JOIN model_has_roles mr ON mr.model_id = u.id AND mr.model_type = $2 \
         JOIN roles r ON r.id = mr.role_id \
         WHERE s.token_hash = $1 AND s.expires_at > now() AND u.deleted_at IS NULL \
         AND r.name = 'admin' AND r.guard_name = 'web' AND u.two_factor_enabled = TRUE \
         AND s.two_factor_verified_at > now() - INTERVAL '12 hours'",
    )
    .bind(hash_token(&token))
    .bind(LARAVEL_USER_TYPE)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::Forbidden("Administrator access requires an active 2FA verification.".into())
    })?;
    Ok(session)
}

async fn lookup_session(state: &AppState, token: &str) -> Result<Option<SessionRow>, ApiError> {
    if !valid_token(token) {
        return Ok(None);
    }
    sqlx::query_as::<_, SessionRow>(
        "SELECT s.user_id, s.csrf_hash FROM browser_sessions s \
         JOIN users u ON u.id = s.user_id \
         WHERE s.token_hash = $1 AND s.expires_at > now() AND u.deleted_at IS NULL",
    )
    .bind(hash_token(token))
    .fetch_optional(&state.db)
    .await
    .map_err(ApiError::from)
}

pub(crate) fn verify_session_csrf(
    headers: &HeaderMap,
    session: &SessionRow,
) -> Result<(), ApiError> {
    let token = csrf_pair(headers)?;
    verify_session_csrf_value(&session.csrf_hash, &token)
}

pub(crate) fn verify_admin_csrf(
    headers: &HeaderMap,
    session: &AdminSession,
) -> Result<(), ApiError> {
    let token = csrf_pair(headers)?;
    verify_session_csrf_value(&session.csrf_hash, &token)
}

fn verify_session_csrf_value(stored_hash: &[u8], csrf_token: &str) -> Result<(), ApiError> {
    let candidate_hash = Sha256::digest(csrf_token.as_bytes());
    if stored_hash.len() != candidate_hash.len()
        || stored_hash.ct_eq(candidate_hash.as_slice()).unwrap_u8() != 1
    {
        return Err(csrf_error());
    }
    Ok(())
}

async fn create_session(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: i64,
    csrf_token: &str,
    headers: &HeaderMap,
) -> Result<String, ApiError> {
    if let Some(previous) = cookie_value(headers, SESSION_COOKIE)
        && valid_token(&previous)
    {
        sqlx::query("DELETE FROM browser_sessions WHERE token_hash = $1")
            .bind(hash_token(&previous))
            .execute(&mut **tx)
            .await?;
    }
    let session_token = random_token()?;
    let session_lifetime_minutes = session_lifetime_minutes();
    let expires_at = Utc::now().naive_utc() + Duration::minutes(session_lifetime_minutes);
    sqlx::query(
        "INSERT INTO browser_sessions (token_hash, csrf_hash, user_id, expires_at) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(hash_token(&session_token))
    .bind(Sha256::digest(csrf_token.as_bytes()).to_vec())
    .bind(user_id)
    .bind(expires_at)
    .execute(&mut **tx)
    .await?;
    Ok(session_token)
}

async fn assign_client_role(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    user_id: i64,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO model_has_roles (role_id, model_type, model_id) \
         SELECT id, $1, $2 FROM roles WHERE name = 'client' AND guard_name = 'web' \
         ON CONFLICT DO NOTHING",
    )
    .bind(LARAVEL_USER_TYPE)
    .bind(user_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn user_response(state: &AppState, user_id: i64) -> Result<UserResponse, ApiError> {
    let row = sqlx::query_as::<_, UserRow>(
        "SELECT id, name, email, password, preferred_locale, two_factor_enabled, created_at, updated_at \
         FROM users WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unauthorized)?;
    let roles = sqlx::query_scalar::<_, String>(
        "SELECT r.name FROM model_has_roles mr JOIN roles r ON r.id = mr.role_id \
         WHERE mr.model_type = $1 AND mr.model_id = $2 ORDER BY r.name",
    )
    .bind(LARAVEL_USER_TYPE)
    .bind(user_id)
    .fetch_all(&state.db)
    .await?;
    Ok(UserResponse {
        id: row.id,
        name: row.name,
        email: row.email,
        preferred_locale: row.preferred_locale,
        two_factor_enabled: row.two_factor_enabled,
        created_at: row.created_at,
        updated_at: row.updated_at,
        roles,
    })
}

fn validate_registration(
    name: &str,
    email: &str,
    password: &str,
    confirmation: &str,
) -> Result<(), ApiError> {
    if name.is_empty() || name.chars().count() > 255 {
        return Err(ApiError::BadRequest(
            "The name field is required and may not exceed 255 characters.".into(),
        ));
    }
    if !valid_email(email) || email.len() > 255 {
        return Err(ApiError::BadRequest("The email address is invalid.".into()));
    }
    if password.chars().count() < 8 || password.len() > 1024 {
        return Err(ApiError::BadRequest(
            "The password must be at least 8 characters.".into(),
        ));
    }
    if password != confirmation {
        return Err(ApiError::BadRequest(
            "The password confirmation does not match.".into(),
        ));
    }
    Ok(())
}

fn valid_email(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !email.chars().any(char::is_whitespace)
}

fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn random_token() -> Result<String, ApiError> {
    let mut token = [0_u8; 32];
    getrandom::fill(&mut token)
        .map_err(|_| ApiError::Unavailable("secure randomness is unavailable"))?;
    Ok(token.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn hash_token(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .find_map(|cookie| {
            let (cookie_name, value) = cookie.trim().split_once('=')?;
            (cookie_name == name).then(|| value.to_owned())
        })
}

fn cookie_header(
    name: &str,
    value: &str,
    http_only: bool,
    max_age: Option<i64>,
) -> Result<HeaderValue, ApiError> {
    let mut cookie = format!("{name}={value}; Path=/; SameSite=Lax");
    if http_only {
        cookie.push_str("; HttpOnly");
    }
    if secure_cookie_enabled(
        env::var("APP_ENV").ok().as_deref(),
        env::var("SESSION_COOKIE_SECURE").ok().as_deref(),
    ) {
        cookie.push_str("; Secure");
    }
    if let Some(seconds) = max_age {
        cookie.push_str(&format!("; Max-Age={seconds}"));
    }
    HeaderValue::from_str(&cookie).map_err(|_| ApiError::Internal)
}

fn with_session_cookies(
    mut response: Response,
    session_token: &str,
    csrf_token: &str,
) -> Result<Response, ApiError> {
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let lifetime_seconds = session_lifetime_minutes() * 60;
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(SESSION_COOKIE, session_token, true, Some(lifetime_seconds))?,
    );
    response.headers_mut().append(
        header::SET_COOKIE,
        cookie_header(CSRF_COOKIE, csrf_token, false, Some(lifetime_seconds))?,
    );
    Ok(response)
}

fn session_lifetime_minutes() -> i64 {
    session_lifetime_from_values(
        env::var("SESSION_LIFETIME_MINUTES").ok().as_deref(),
        env::var("SESSION_LIFETIME").ok().as_deref(),
    )
}

fn session_lifetime_from_values(primary: Option<&str>, alias: Option<&str>) -> i64 {
    primary
        .or(alias)
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| (5..=43_200).contains(value))
        .unwrap_or(120)
}

fn secure_cookie_enabled(app_env: Option<&str>, configured: Option<&str>) -> bool {
    match configured
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("true" | "1" | "yes" | "on") => true,
        Some("false" | "0" | "no" | "off") => false,
        _ => app_env.is_some_and(|value| {
            value.eq_ignore_ascii_case("production") || value.eq_ignore_ascii_case("staging")
        }),
    }
}

fn csrf_error() -> ApiError {
    ApiError::Forbidden("CSRF token mismatch.".into())
}

fn is_unique_violation(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(|database| database.code())
        .is_some_and(|code| code == "23505")
}

async fn hash_password(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|hash| hash.to_string())
            .map_err(|_| ApiError::Internal)
    })
    .await
    .map_err(|_| ApiError::Internal)?
}

async fn verify_password(
    password: String,
    existing_hash: String,
) -> Result<Option<Option<String>>, ApiError> {
    tokio::task::spawn_blocking(move || {
        if existing_hash.starts_with("$argon2") {
            let parsed = PasswordHash::new(&existing_hash).ok()?;
            if Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
            {
                Some(None)
            } else {
                None
            }
        } else if existing_hash.starts_with("$2")
            && bcrypt::verify(&password, &existing_hash).unwrap_or(false)
        {
            let salt = SaltString::generate(&mut OsRng);
            let upgraded = Argon2::default()
                .hash_password(password.as_bytes(), &salt)
                .ok()?
                .to_string();
            Some(Some(upgraded))
        } else {
            None
        }
    })
    .await
    .map_err(|_| ApiError::Internal)
}

async fn burn_password_verification(password: String) -> Result<(), ApiError> {
    let _ = hash_password(password).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        decrypt_totp_secret_with_key, encrypt_totp_secret_with_key, normalize_email,
        secure_cookie_enabled, session_lifetime_from_values, valid_email, valid_token,
    };

    #[test]
    fn validates_and_normalizes_auth_inputs() {
        assert_eq!(normalize_email("  User@Example.com "), "user@example.com");
        assert!(valid_email("user@example.com"));
        assert!(!valid_email("user@localhost"));
        assert!(!valid_email("two words@example.com"));
    }

    #[test]
    fn session_token_shape_is_fixed_and_hex_only() {
        assert!(valid_token(&"ab".repeat(32)));
        assert!(!valid_token(&"ab".repeat(31)));
        assert!(!valid_token(&format!("{}g", "a".repeat(63))));
    }

    #[test]
    fn totp_secret_uses_laravel_compatible_authenticated_encryption() {
        let key = [0x5a; 32];
        let secret = "JBSWY3DPEHPK3PXP";
        let encrypted = encrypt_totp_secret_with_key(secret, &key).unwrap();
        assert_ne!(encrypted, secret);
        assert_eq!(
            decrypt_totp_secret_with_key(&encrypted, &key).unwrap(),
            secret
        );
        assert!(decrypt_totp_secret_with_key(&encrypted, &[0x6b; 32]).is_err());
    }

    #[test]
    fn secure_cookie_defaults_on_for_staging_and_production_and_honors_override() {
        assert!(secure_cookie_enabled(Some("staging"), None));
        assert!(secure_cookie_enabled(Some("production"), None));
        assert!(!secure_cookie_enabled(Some("local"), None));
        assert!(!secure_cookie_enabled(Some("production"), Some("false")));
        assert!(secure_cookie_enabled(Some("local"), Some("true")));
    }

    #[test]
    fn session_lifetime_prefers_minutes_and_supports_legacy_alias() {
        assert_eq!(session_lifetime_from_values(Some("45"), Some("60")), 45);
        assert_eq!(session_lifetime_from_values(None, Some("90")), 90);
        assert_eq!(session_lifetime_from_values(Some("2"), Some("90")), 120);
    }
}
