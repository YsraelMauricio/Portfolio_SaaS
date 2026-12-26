use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use chrono::{Months, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth, quotes};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SubscribeRequest {
    plan_id: i64,
    billing_cycle: String,
}

pub(crate) async fn public_plans(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, name, description, monthly_price_usd, annual_price_usd, \
         included_hours_month, response_time_hours, active, created_at, updated_at \
         FROM maintenance_plans WHERE active = TRUE ORDER BY id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        json!({"data": rows.into_iter().map(plan_value).collect::<Vec<_>>()}),
    ))
}

pub(crate) async fn subscribe(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<SubscribeRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    auth::verify_session_csrf(&headers, &session)?;
    let Json(request) = request.map_err(|_| {
        ApiError::BadRequest("The maintenance subscription request is invalid.".into())
    })?;
    if request.plan_id < 1 || !matches!(request.billing_cycle.as_str(), "monthly" | "annual") {
        return Err(ApiError::BadRequest(
            "Select an active plan and a monthly or annual billing cycle.".into(),
        ));
    }
    let plan_is_active: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM maintenance_plans WHERE id = $1 AND active = TRUE)",
    )
    .bind(request.plan_id)
    .fetch_one(&state.db)
    .await?;
    if !plan_is_active {
        return Err(ApiError::NotFound("Maintenance plan not found.".into()));
    }
    let start_date = Utc::now().date_naive();
    let months = if request.billing_cycle == "monthly" {
        1
    } else {
        12
    };
    let next_billing_date = start_date
        .checked_add_months(Months::new(months))
        .ok_or(ApiError::Internal)?;
    let row = sqlx::query(
        "INSERT INTO maintenance_subscriptions \
         (user_id, plan_id, status, billing_cycle, start_date, next_billing_date) \
         VALUES ($1, $2, 'active', $3, $4, $5) \
         RETURNING id, user_id, plan_id, status, billing_cycle, start_date, \
         next_billing_date, created_at, updated_at",
    )
    .bind(session.user_id)
    .bind(request.plan_id)
    .bind(&request.billing_cycle)
    .bind(start_date)
    .bind(next_billing_date)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": subscription_value(row)})),
    ))
}

pub(crate) async fn cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(subscription_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    update_subscription_status(&state, &headers, subscription_id, "cancelled").await
}

pub(crate) async fn pause(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(subscription_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    update_subscription_status(&state, &headers, subscription_id, "paused").await
}

async fn update_subscription_status(
    state: &AppState,
    headers: &HeaderMap,
    subscription_id: i64,
    status: &str,
) -> Result<Json<Value>, ApiError> {
    let session = auth::authenticated_session(state, headers).await?;
    auth::verify_session_csrf(headers, &session)?;
    let row = sqlx::query(
        "UPDATE maintenance_subscriptions SET status = $1, updated_at = now() \
         WHERE id = $2 AND user_id = $3 \
         RETURNING id, user_id, plan_id, status, billing_cycle, start_date, \
         next_billing_date, created_at, updated_at",
    )
    .bind(status)
    .bind(subscription_id)
    .bind(session.user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Maintenance subscription not found.".into()))?;
    Ok(Json(json!({"data": subscription_value(row)})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreatePlanRequest {
    name: String,
    description: String,
    monthly_price_usd: Decimal,
    annual_price_usd: Decimal,
    included_hours_month: i32,
    response_time_hours: i32,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePlanRequest {
    name: Option<String>,
    description: Option<String>,
    monthly_price_usd: Option<Decimal>,
    annual_price_usd: Option<Decimal>,
    included_hours_month: Option<i32>,
    response_time_hours: Option<i32>,
    active: Option<bool>,
}

pub(crate) async fn admin_plans(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT id, name, description, monthly_price_usd, annual_price_usd, \
         included_hours_month, response_time_hours, active, created_at, updated_at \
         FROM maintenance_plans ORDER BY id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        json!({"data": rows.into_iter().map(plan_value).collect::<Vec<_>>()}),
    ))
}

pub(crate) async fn create_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<CreatePlanRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    admin_write_auth(&state, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The maintenance plan is invalid.".into()))?;
    validate_plan(
        &request.name,
        &request.description,
        request.monthly_price_usd,
        request.annual_price_usd,
        request.included_hours_month,
        request.response_time_hours,
    )?;
    let row = sqlx::query(
        "INSERT INTO maintenance_plans (name, description, monthly_price_usd, \
         annual_price_usd, included_hours_month, response_time_hours, active) \
         VALUES ($1, $2, $3, $4, $5, $6, $7) \
         RETURNING id, name, description, monthly_price_usd, annual_price_usd, \
         included_hours_month, response_time_hours, active, created_at, updated_at",
    )
    .bind(request.name.trim())
    .bind(request.description.trim())
    .bind(request.monthly_price_usd)
    .bind(request.annual_price_usd)
    .bind(request.included_hours_month)
    .bind(request.response_time_hours)
    .bind(request.active.unwrap_or(true))
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, Json(json!({"data": plan_value(row)}))))
}

pub(crate) async fn update_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(plan_id): Path<i64>,
    request: Result<Json<UpdatePlanRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    admin_write_auth(&state, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The maintenance plan is invalid.".into()))?;
    if let Some(name) = request.name.as_deref()
        && (name.trim().is_empty() || name.chars().count() > 255)
    {
        return Err(ApiError::BadRequest(
            "The maintenance plan name is invalid.".into(),
        ));
    }
    if request
        .description
        .as_deref()
        .is_some_and(|description| description.trim().is_empty())
        || request
            .monthly_price_usd
            .is_some_and(|price| price < Decimal::ZERO)
        || request
            .annual_price_usd
            .is_some_and(|price| price < Decimal::ZERO)
        || request.included_hours_month.is_some_and(|hours| hours < 0)
        || request.response_time_hours.is_some_and(|hours| hours < 0)
    {
        return Err(ApiError::BadRequest(
            "The maintenance plan values are invalid.".into(),
        ));
    }
    let row = sqlx::query(
        "UPDATE maintenance_plans SET name = COALESCE($1, name), \
         description = COALESCE($2, description), \
         monthly_price_usd = COALESCE($3, monthly_price_usd), \
         annual_price_usd = COALESCE($4, annual_price_usd), \
         included_hours_month = COALESCE($5, included_hours_month), \
         response_time_hours = COALESCE($6, response_time_hours), \
         active = COALESCE($7, active), updated_at = now() WHERE id = $8 \
         RETURNING id, name, description, monthly_price_usd, annual_price_usd, \
         included_hours_month, response_time_hours, active, created_at, updated_at",
    )
    .bind(request.name.as_deref().map(str::trim))
    .bind(request.description.as_deref().map(str::trim))
    .bind(request.monthly_price_usd)
    .bind(request.annual_price_usd)
    .bind(request.included_hours_month)
    .bind(request.response_time_hours)
    .bind(request.active)
    .bind(plan_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Maintenance plan not found.".into()))?;
    Ok(Json(json!({"data": plan_value(row)})))
}

pub(crate) async fn deactivate_plan(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(plan_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    admin_write_auth(&state, &headers).await?;
    let row = sqlx::query(
        "UPDATE maintenance_plans SET active = FALSE, updated_at = now() WHERE id = $1 \
         RETURNING id, name, description, monthly_price_usd, annual_price_usd, \
         included_hours_month, response_time_hours, active, created_at, updated_at",
    )
    .bind(plan_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Maintenance plan not found.".into()))?;
    Ok(Json(json!({"data": plan_value(row)})))
}

async fn admin_write_auth(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let admin = auth::require_admin_2fa(state, headers).await?;
    auth::verify_admin_csrf(headers, &admin)
}

fn validate_plan(
    name: &str,
    description: &str,
    monthly_price: Decimal,
    annual_price: Decimal,
    included_hours: i32,
    response_hours: i32,
) -> Result<(), ApiError> {
    if name.trim().is_empty()
        || name.chars().count() > 255
        || description.trim().is_empty()
        || monthly_price < Decimal::ZERO
        || annual_price < Decimal::ZERO
        || included_hours < 0
        || response_hours < 0
    {
        return Err(ApiError::BadRequest(
            "The maintenance plan values are invalid.".into(),
        ));
    }
    Ok(())
}

fn plan_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "name": row.get::<String, _>("name"),
        "description": row.get::<String, _>("description"),
        "monthly_price_usd": quotes::decimal_number(row.get("monthly_price_usd")),
        "annual_price_usd": quotes::decimal_number(row.get("annual_price_usd")),
        "included_hours_month": row.get::<i32, _>("included_hours_month"),
        "response_time_hours": row.get::<i32, _>("response_time_hours"),
        "active": row.get::<bool, _>("active"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    })
}

fn subscription_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "user_id": row.get::<i64, _>("user_id"),
        "plan_id": row.get::<i64, _>("plan_id"),
        "status": row.get::<String, _>("status"),
        "billing_cycle": row.get::<String, _>("billing_cycle"),
        "start_date": row.get::<NaiveDate, _>("start_date"),
        "next_billing_date": row.get::<NaiveDate, _>("next_billing_date"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    })
}
