use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::HeaderMap,
};
use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth};

#[derive(Debug, Deserialize)]
pub(crate) struct ListProjectsQuery {
    page: Option<i64>,
    per_page: Option<i64>,
    is_test: Option<bool>,
}

pub(crate) async fn index(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<ListProjectsQuery>,
) -> Result<Json<Value>, ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    let admin: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM model_has_roles mr JOIN roles r ON r.id = mr.role_id \
         WHERE mr.model_id = $1 AND mr.model_type = 'App\\Models\\User' \
         AND r.name = 'admin' AND r.guard_name = 'web')",
    )
    .bind(session.user_id)
    .fetch_one(&state.db)
    .await?;
    if admin {
        auth::require_admin_2fa(&state, &headers).await?;
    }

    let page = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let per_page = query.per_page.unwrap_or(20).clamp(1, 100);
    let is_test = if admin {
        Some(query.is_test.unwrap_or(false))
    } else {
        None
    };
    let user_filter = if admin { None } else { Some(session.user_id) };
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM projects WHERE ($1::BIGINT IS NULL OR user_id = $1) \
         AND ($2::BOOLEAN IS NULL OR is_test = $2)",
    )
    .bind(user_filter)
    .bind(is_test)
    .fetch_one(&state.db)
    .await?;
    let rows = sqlx::query(
        "SELECT p.id, p.quote_id, p.user_id, p.status, p.actual_start_date, \
         p.confirmed_delivery_date, p.actual_delivery_date, p.paused_days, \
         p.scope_changed, p.is_test, p.created_at, p.updated_at, u.name AS user_name, \
         u.email AS user_email FROM projects p JOIN users u ON u.id = p.user_id \
         WHERE ($1::BIGINT IS NULL OR p.user_id = $1) \
         AND ($2::BOOLEAN IS NULL OR p.is_test = $2) \
         ORDER BY p.created_at DESC, p.id DESC LIMIT $3 OFFSET $4",
    )
    .bind(user_filter)
    .bind(is_test)
    .bind(per_page)
    .bind((page - 1) * per_page)
    .fetch_all(&state.db)
    .await?;
    let data = rows.into_iter().map(project_row_json).collect::<Vec<_>>();
    Ok(Json(json!({
        "data": data,
        "meta": {
            "current_page": page,
            "last_page": (total + per_page - 1) / per_page,
            "per_page": per_page,
            "total": total
        }
    })))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    let owner_id: Option<i64> = sqlx::query_scalar("SELECT user_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(&state.db)
        .await?;
    let owner_id = owner_id.ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    if owner_id != session.user_id {
        let admin_role: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM model_has_roles mr JOIN roles r ON r.id = mr.role_id \
             WHERE mr.model_id = $1 AND mr.model_type = 'App\\Models\\User' \
             AND r.name = 'admin' AND r.guard_name = 'web')",
        )
        .bind(session.user_id)
        .fetch_one(&state.db)
        .await?;
        if !admin_role {
            return Err(ApiError::NotFound("Project not found.".into()));
        }
        auth::require_admin_2fa(&state, &headers).await?;
    }
    let mut project = project_by_id(&state, project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    let milestones = sqlx::query(
        "SELECT id, project_id, name, estimated_date, completed_date, sort_order, \
         created_at, updated_at FROM project_milestones WHERE project_id = $1 \
         ORDER BY sort_order, id",
    )
    .bind(project_id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| {
        json!({
            "id": row.get::<i64, _>("id"),
            "project_id": row.get::<i64, _>("project_id"),
            "name": row.get::<String, _>("name"),
            "estimated_date": row.get::<NaiveDate, _>("estimated_date"),
            "completed_date": row.get::<Option<NaiveDate>, _>("completed_date"),
            "sort_order": row.get::<i32, _>("sort_order"),
            "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
            "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
        })
    })
    .collect::<Vec<_>>();
    project["milestones"] = json!(milestones);
    Ok(Json(json!({"data": project})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProjectRequest {
    status: Option<String>,
    scope_changed: Option<bool>,
}

pub(crate) async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<i64>,
    request: Result<Json<UpdateProjectRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The project update is invalid.".into()))?;
    if request.status.is_none() && request.scope_changed.is_none() {
        return Err(ApiError::BadRequest(
            "Provide a project field to update.".into(),
        ));
    }
    if request.status.as_deref().is_some_and(|status| {
        !matches!(
            status,
            "submitted"
                | "under_review"
                | "approved"
                | "in_development"
                | "delivered"
                | "cancelled"
        )
    }) {
        return Err(ApiError::BadRequest(
            "The project status is invalid.".into(),
        ));
    }

    let current_status: Option<String> =
        sqlx::query_scalar("SELECT status FROM projects WHERE id = $1")
            .bind(project_id)
            .fetch_optional(&state.db)
            .await?;
    let current_status =
        current_status.ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    if request.status.is_some() && matches!(current_status.as_str(), "delivered" | "cancelled") {
        return Err(ApiError::BadRequest(format!(
            "Cannot change status from \"{current_status}\". Terminal statuses cannot be changed."
        )));
    }
    sqlx::query(
        "UPDATE projects SET status = COALESCE($1, status), \
         scope_changed = COALESCE($2, scope_changed), \
         actual_delivery_date = CASE WHEN $1 = 'delivered' THEN CURRENT_DATE ELSE actual_delivery_date END, \
         updated_at = now() WHERE id = $3",
    )
    .bind(request.status)
    .bind(request.scope_changed)
    .bind(project_id)
    .execute(&state.db)
    .await?;
    let project = project_by_id(&state, project_id)
        .await?
        .ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    Ok(Json(json!({"data": project})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateMilestoneRequest {
    name: String,
    estimated_date: String,
    completed_date: Option<String>,
    sort_order: i32,
}

pub(crate) async fn create_milestone(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<i64>,
    request: Result<Json<CreateMilestoneRequest>, JsonRejection>,
) -> Result<(axum::http::StatusCode, Json<Value>), ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The milestone is invalid.".into()))?;
    let name = request.name.trim();
    if name.is_empty() || name.chars().count() > 255 || request.sort_order < 0 {
        return Err(ApiError::BadRequest("The milestone is invalid.".into()));
    }
    let estimated_date = NaiveDate::parse_from_str(&request.estimated_date, "%Y-%m-%d")
        .map_err(|_| ApiError::BadRequest("estimated_date must use YYYY-MM-DD.".into()))?;
    let completed_date = request
        .completed_date
        .as_deref()
        .map(|date| NaiveDate::parse_from_str(date, "%Y-%m-%d"))
        .transpose()
        .map_err(|_| ApiError::BadRequest("completed_date must use YYYY-MM-DD.".into()))?;
    let project_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM projects WHERE id = $1)")
            .bind(project_id)
            .fetch_one(&state.db)
            .await?;
    if !project_exists {
        return Err(ApiError::NotFound("Project not found.".into()));
    }
    let row = sqlx::query(
        "INSERT INTO project_milestones (project_id, name, estimated_date, completed_date, sort_order) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id, project_id, name, estimated_date, \
         completed_date, sort_order, created_at, updated_at",
    )
    .bind(project_id)
    .bind(name)
    .bind(estimated_date)
    .bind(completed_date)
    .bind(request.sort_order)
    .fetch_one(&state.db)
    .await?;
    Ok((
        axum::http::StatusCode::CREATED,
        Json(json!({
            "data": {
                "id": row.get::<i64, _>("id"),
                "project_id": row.get::<i64, _>("project_id"),
                "name": row.get::<String, _>("name"),
                "estimated_date": row.get::<NaiveDate, _>("estimated_date"),
                "completed_date": row.get::<Option<NaiveDate>, _>("completed_date"),
                "sort_order": row.get::<i32, _>("sort_order"),
                "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
                "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
            }
        })),
    ))
}

pub(crate) async fn pause_clock(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(project_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let paused_days: Option<i32> = sqlx::query_scalar(
        "UPDATE projects SET paused_days = paused_days + 1, updated_at = now() \
         WHERE id = $1 RETURNING paused_days",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await?;
    let paused_days = paused_days.ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    Ok(Json(
        json!({"data": {"id": project_id, "paused_days": paused_days}}),
    ))
}

fn project_row_json(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "quote_id": row.get::<Option<i64>, _>("quote_id"),
        "user_id": row.get::<i64, _>("user_id"),
        "status": row.get::<String, _>("status"),
        "actual_start_date": row.get::<Option<NaiveDate>, _>("actual_start_date"),
        "confirmed_delivery_date": row.get::<Option<NaiveDate>, _>("confirmed_delivery_date"),
        "actual_delivery_date": row.get::<Option<NaiveDate>, _>("actual_delivery_date"),
        "paused_days": row.get::<i32, _>("paused_days"),
        "scope_changed": row.get::<bool, _>("scope_changed"),
        "is_test": row.get::<bool, _>("is_test"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at"),
        "user": {
            "id": row.get::<i64, _>("user_id"),
            "name": row.get::<String, _>("user_name"),
            "email": row.get::<String, _>("user_email")
        }
    })
}

async fn project_by_id(state: &AppState, project_id: i64) -> Result<Option<Value>, ApiError> {
    let row = sqlx::query(
        "SELECT p.id, p.quote_id, p.user_id, p.status, p.actual_start_date, \
         p.confirmed_delivery_date, p.actual_delivery_date, p.paused_days, \
         p.scope_changed, p.is_test, p.created_at, p.updated_at, u.name AS user_name, \
         u.email AS user_email FROM projects p JOIN users u ON u.id = p.user_id WHERE p.id = $1",
    )
    .bind(project_id)
    .fetch_optional(&state.db)
    .await?;
    Ok(row.map(project_row_json))
}
