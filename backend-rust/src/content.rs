use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LinkUpdate {
    id: i64,
    url: String,
    visible: bool,
    sort_order: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateLinksRequest {
    links: Vec<LinkUpdate>,
}

pub(crate) async fn public_profile_links(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, key, url, visible, sort_order FROM profile_links \
         WHERE visible = TRUE ORDER BY sort_order, id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({"data": rows_to_links(rows)})))
}

pub(crate) async fn admin_profile_links(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT id, key, url, visible, sort_order FROM profile_links ORDER BY sort_order, id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({"data": rows_to_links(rows)})))
}

pub(crate) async fn update_profile_links(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<UpdateLinksRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The profile links request is invalid.".into()))?;
    if request.links.is_empty() || request.links.len() > 100 {
        return Err(ApiError::BadRequest(
            "The links field must contain between 1 and 100 entries.".into(),
        ));
    }
    let mut seen = std::collections::HashSet::with_capacity(request.links.len());
    for link in &request.links {
        if link.id <= 0
            || !seen.insert(link.id)
            || link.sort_order < 0
            || !valid_external_url(&link.url)
        {
            return Err(ApiError::BadRequest(
                "Every link must have a unique id, non-negative sort_order, and an HTTP(S) URL."
                    .into(),
            ));
        }
    }
    let mut tx = state.db.begin().await?;
    for link in request.links {
        let result = sqlx::query(
            "UPDATE profile_links SET url = $1, visible = $2, sort_order = $3, updated_at = now() \
             WHERE id = $4",
        )
        .bind(link.url)
        .bind(link.visible)
        .bind(link.sort_order)
        .bind(link.id)
        .execute(&mut *tx)
        .await?;
        if result.rows_affected() == 0 {
            return Err(ApiError::NotFound("Profile link not found.".into()));
        }
    }
    tx.commit().await?;
    let rows = sqlx::query(
        "SELECT id, key, url, visible, sort_order FROM profile_links ORDER BY sort_order, id",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({"data": rows_to_links(rows)})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewTestimonial {
    client_name: String,
    company_role: Option<String>,
    content: String,
    rating: Option<i16>,
    project_id: Option<i64>,
}

pub(crate) async fn public_testimonials(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, client_name, company_role, content, rating, project_id, avatar_media_id, \
         status, created_at, updated_at FROM testimonials WHERE status = 'approved' \
         ORDER BY created_at DESC, id DESC",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(json!({"data": rows_to_testimonials(rows)})))
}

pub(crate) async fn store_testimonial(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewTestimonial>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    auth::verify_session_csrf(&headers, &session)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The testimonial request is invalid.".into()))?;
    let client_name = request.client_name.trim();
    let content = request.content.trim();
    if client_name.is_empty() || client_name.chars().count() > 255 {
        return Err(ApiError::BadRequest(
            "The client_name field is required and may not exceed 255 characters.".into(),
        ));
    }
    if content.is_empty() || content.chars().count() > 5000 {
        return Err(ApiError::BadRequest(
            "The content field is required and may not exceed 5000 characters.".into(),
        ));
    }
    if request
        .company_role
        .as_ref()
        .is_some_and(|role| role.chars().count() > 255)
    {
        return Err(ApiError::BadRequest(
            "The company_role field may not exceed 255 characters.".into(),
        ));
    }
    if request
        .rating
        .is_some_and(|rating| !(1..=5).contains(&rating))
    {
        return Err(ApiError::BadRequest(
            "The rating field must be between 1 and 5.".into(),
        ));
    }
    if let Some(project_id) = request.project_id {
        let owned: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id = $1 AND user_id = $2)",
        )
        .bind(project_id)
        .bind(session.user_id)
        .fetch_one(&state.db)
        .await?;
        if !owned {
            return Err(ApiError::NotFound("Project not found.".into()));
        }
    }
    let row = sqlx::query(
        "INSERT INTO testimonials (client_name, company_role, content, rating, project_id, status) \
         VALUES ($1, $2, $3, $4, $5, 'pending') \
         RETURNING id, client_name, company_role, content, rating, project_id, avatar_media_id, status, created_at, updated_at",
    )
    .bind(client_name)
    .bind(request.company_role)
    .bind(content)
    .bind(request.rating)
    .bind(request.project_id)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": testimonial_row(row)})),
    ))
}

#[derive(Debug, Deserialize)]
pub(crate) struct TestimonialFilter {
    status: Option<String>,
}

pub(crate) async fn admin_testimonials(
    State(state): State<AppState>,
    headers: HeaderMap,
    filter: Result<Query<TestimonialFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The testimonial filter is invalid.".into()))?;
    if filter
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "pending" | "approved" | "rejected"))
    {
        return Err(ApiError::BadRequest(
            "The status filter must be pending, approved, or rejected.".into(),
        ));
    }
    let rows = sqlx::query(
        "SELECT t.id, t.client_name, t.company_role, t.content, t.rating, t.project_id, \
         t.avatar_media_id, t.status, t.created_at, t.updated_at, u.name AS author_name, \
         p.status AS project_status FROM testimonials t \
         LEFT JOIN projects p ON p.id = t.project_id \
         LEFT JOIN users u ON u.id = p.user_id \
         WHERE ($1::TEXT IS NULL OR t.status = $1) \
         ORDER BY t.created_at DESC, t.id DESC",
    )
    .bind(filter.status)
    .fetch_all(&state.db)
    .await?;
    let data = rows
        .into_iter()
        .map(|row| {
            let project_status = row
                .try_get::<Option<String>, _>("project_status")
                .ok()
                .flatten()
                .map_or(Value::Null, Value::String);
            let author_name = row
                .try_get::<Option<String>, _>("author_name")
                .ok()
                .flatten()
                .map_or(Value::Null, Value::String);
            let mut value = testimonial_row(row);
            value["project_status"] = project_status;
            value["author_name"] = author_name;
            value
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn approve_testimonial(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    update_testimonial_status(&state, &headers, id, "approved").await
}

pub(crate) async fn reject_testimonial(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    update_testimonial_status(&state, &headers, id, "rejected").await
}

async fn update_testimonial_status(
    state: &AppState,
    headers: &HeaderMap,
    id: i64,
    status: &str,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(state, headers).await?;
    auth::verify_admin_csrf(headers, &admin)?;
    let row = sqlx::query(
        "UPDATE testimonials SET status = $1, updated_at = now() WHERE id = $2 \
         RETURNING id, client_name, company_role, content, rating, project_id, avatar_media_id, status, created_at, updated_at",
    )
    .bind(status)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Testimonial not found.".into()))?;
    Ok(Json(json!({"data": testimonial_row(row)})))
}

fn rows_to_links(rows: Vec<sqlx::postgres::PgRow>) -> Vec<Value> {
    rows.into_iter()
        .map(|row| {
            json!({
                "id": row.get::<i64, _>("id"),
                "key": row.get::<String, _>("key"),
                "url": row.get::<String, _>("url"),
                "visible": row.get::<bool, _>("visible"),
                "sort_order": row.get::<i32, _>("sort_order")
            })
        })
        .collect()
}

fn rows_to_testimonials(rows: Vec<sqlx::postgres::PgRow>) -> Vec<Value> {
    rows.into_iter().map(testimonial_row).collect()
}

fn testimonial_row(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "client_name": row.get::<String, _>("client_name"),
        "company_role": row.get::<Option<String>, _>("company_role"),
        "content": row.get::<String, _>("content"),
        "rating": row.get::<Option<i16>, _>("rating"),
        "project_id": row.get::<Option<i64>, _>("project_id"),
        "avatar_media_id": row.get::<Option<i64>, _>("avatar_media_id"),
        "status": row.get::<String, _>("status"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    })
}

pub(crate) fn valid_external_url(value: &str) -> bool {
    if value.is_empty() || value.chars().count() > 2048 {
        return false;
    }
    url::Url::parse(value)
        .ok()
        .is_some_and(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
}

#[cfg(test)]
mod tests {
    use super::valid_external_url;

    #[test]
    fn profile_links_accept_only_bounded_http_urls() {
        assert!(valid_external_url("https://example.com/profile"));
        assert!(valid_external_url("http://localhost:3000"));
        assert!(!valid_external_url("javascript:alert(1)"));
        assert!(!valid_external_url("mailto:test@example.com"));
        assert!(!valid_external_url("https://"));
    }
}
