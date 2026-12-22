use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::HeaderMap,
};
use serde_json::{Map, Value};
use sqlx::Row;

use crate::{ApiError, AppState, auth};

const PUBLIC_KEYS: [&str; 3] = [
    "contact_email",
    "contact_phone",
    "next_available_start_date",
];

pub(crate) async fn public_settings(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query("SELECT key, value FROM settings WHERE key = ANY($1) ORDER BY key")
        .bind(PUBLIC_KEYS.as_slice())
        .fetch_all(&state.db)
        .await?;
    Ok(Json(serde_json::json!({"data": rows_to_object(rows)})))
}

pub(crate) async fn admin_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query("SELECT key, value FROM settings ORDER BY key")
        .fetch_all(&state.db)
        .await?;
    Ok(Json(serde_json::json!({"data": rows_to_object(rows)})))
}

pub(crate) async fn update_admin_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<Value>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The settings request is invalid.".into()))?;
    let values = request.as_object().ok_or_else(|| {
        ApiError::BadRequest("The settings request must be a JSON object of string values.".into())
    })?;
    if values.is_empty() || values.len() > 100 {
        return Err(ApiError::BadRequest(
            "Update between 1 and 100 settings at a time.".into(),
        ));
    }
    if values.iter().any(|(key, value)| {
        key.trim().is_empty()
            || key.chars().count() > 255
            || !value.is_string()
            || value
                .as_str()
                .is_some_and(|value| value.chars().count() > 10_000)
    }) {
        return Err(ApiError::BadRequest(
            "Setting keys must be strings up to 255 characters and values strings up to 10000 characters."
                .into(),
        ));
    }
    let mut tx = state.db.begin().await?;
    for (key, value) in values {
        sqlx::query(
            "INSERT INTO settings (key, value, updated_at) VALUES ($1, $2, now()) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        )
        .bind(key)
        .bind(value.as_str().expect("settings values were validated"))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    let rows = sqlx::query("SELECT key, value FROM settings ORDER BY key")
        .fetch_all(&state.db)
        .await?;
    // The Rust settings reads query PostgreSQL directly, so no Redis settings cache can go stale.
    Ok(Json(serde_json::json!({"data": rows_to_object(rows)})))
}

fn rows_to_object(rows: Vec<sqlx::postgres::PgRow>) -> Value {
    let mut data = Map::with_capacity(rows.len());
    for row in rows {
        data.insert(row.get::<String, _>("key"), Value::String(row.get("value")));
    }
    Value::Object(data)
}
