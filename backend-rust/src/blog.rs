use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, Row};

use crate::{ApiError, AppState, auth};

const DEFAULT_LOCALE: &str = "en";
const DEFAULT_PER_PAGE: i64 = 12;
const MAX_PER_PAGE: i64 = 50;

#[derive(Debug, Deserialize)]
pub(crate) struct PublicBlogFilter {
    locale: Option<String>,
    pillar: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Debug, FromRow)]
struct BlogListRow {
    id: i64,
    slug: String,
    pillar: String,
    featured_image_media_id: Option<i64>,
    published_at: Option<chrono::NaiveDateTime>,
    author_id: i64,
    author_name: String,
    translation_id: Option<i64>,
    locale: Option<String>,
    title: Option<String>,
    summary: Option<String>,
    meta_title: Option<String>,
    meta_description: Option<String>,
}

pub(crate) async fn public_posts(
    State(state): State<AppState>,
    filter: Result<Query<PublicBlogFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The blog filter is invalid.".into()))?;
    let locale = filter.locale.unwrap_or_else(|| DEFAULT_LOCALE.to_owned());
    if locale.is_empty() || locale.len() > 5 {
        return Err(ApiError::BadRequest(
            "The locale parameter is invalid.".into(),
        ));
    }
    if filter.pillar.as_deref().is_some_and(|pillar| {
        !matches!(
            pillar,
            "case_study" | "educational" | "applied_ai" | "tutorial"
        )
    }) {
        return Err(ApiError::BadRequest(
            "The pillar parameter is invalid.".into(),
        ));
    }
    let page = filter.page.unwrap_or(1).max(1);
    let per_page = filter
        .per_page
        .unwrap_or(DEFAULT_PER_PAGE)
        .clamp(1, MAX_PER_PAGE);
    let offset = page.saturating_sub(1).saturating_mul(per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM blog_posts b WHERE b.status = 'published' AND b.deleted_at IS NULL \
         AND b.published_at IS NOT NULL AND b.published_at <= now() \
         AND ($1::TEXT IS NULL OR b.pillar = $1)",
    )
    .bind(&filter.pillar)
    .fetch_one(&state.db)
    .await?;
    let rows = sqlx::query_as::<_, BlogListRow>(
        "SELECT b.id, b.slug, b.pillar, b.featured_image_media_id, b.published_at, \
         b.author_id, u.name AS author_name, t.id AS translation_id, t.locale, t.title, \
         t.summary, t.meta_title, t.meta_description \
         FROM blog_posts b JOIN users u ON u.id = b.author_id \
         LEFT JOIN blog_post_translations t ON t.blog_post_id = b.id AND t.locale = $1 \
         WHERE b.status = 'published' AND b.deleted_at IS NULL \
         AND b.published_at IS NOT NULL AND b.published_at <= now() \
         AND ($2::TEXT IS NULL OR b.pillar = $2) \
         ORDER BY b.published_at DESC, b.id DESC LIMIT $3 OFFSET $4",
    )
    .bind(&locale)
    .bind(filter.pillar)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;
    let data = rows.into_iter().map(list_item).collect::<Vec<_>>();
    let last_page = (total + per_page - 1) / per_page;
    Ok(Json(json!({
        "data": data,
        "meta": {
            "current_page": page,
            "last_page": last_page.max(1),
            "per_page": per_page,
            "total": total
        }
    })))
}

pub(crate) async fn public_post(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    filter: Result<Query<PublicBlogFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The blog filter is invalid.".into()))?;
    let locale = filter.locale.unwrap_or_else(|| DEFAULT_LOCALE.to_owned());
    if locale.is_empty() || locale.len() > 5 {
        return Err(ApiError::BadRequest(
            "The locale parameter is invalid.".into(),
        ));
    }
    let row = sqlx::query(
        "SELECT b.id, b.slug, b.pillar, b.featured_image_media_id, b.published_at, \
         b.author_id, u.name AS author_name, t.id AS translation_id, t.locale, t.title, \
         t.summary, t.content, t.meta_title, t.meta_description \
         FROM blog_posts b JOIN users u ON u.id = b.author_id \
         LEFT JOIN blog_post_translations t ON t.blog_post_id = b.id AND t.locale = $2 \
         WHERE b.slug = $1 AND b.status = 'published' AND b.deleted_at IS NULL \
         AND b.published_at IS NOT NULL AND b.published_at <= now()",
    )
    .bind(slug)
    .bind(&locale)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Blog post not found.".into()))?;
    let id: i64 = row.get("id");
    let translation = translation_value(
        row.try_get("translation_id").ok().flatten(),
        row.try_get("locale").ok().flatten(),
        row.try_get("title").ok().flatten(),
        row.try_get("summary").ok().flatten(),
        row.try_get("content").ok().flatten(),
        row.try_get("meta_title").ok().flatten(),
        row.try_get("meta_description").ok().flatten(),
    );
    let comments = sqlx::query(
        "SELECT c.id, c.blog_post_id, c.user_id, c.content, c.status, c.created_at, \
         c.updated_at, u.name AS user_name FROM blog_comments c JOIN users u ON u.id = c.user_id \
         WHERE c.blog_post_id = $1 AND c.status = 'approved' AND u.deleted_at IS NULL \
         ORDER BY c.created_at DESC, c.id DESC",
    )
    .bind(id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(comment_value)
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": {
        "id": id,
        "slug": row.get::<String, _>("slug"),
        "pillar": row.get::<String, _>("pillar"),
        "featured_image_media_id": row.get::<Option<i64>, _>("featured_image_media_id"),
        "featured_image_url": row.get::<Option<i64>, _>("featured_image_media_id").map(|media_id| format!("/api/v1/media/{media_id}")),
        "published_at": row.get::<Option<chrono::NaiveDateTime>, _>("published_at"),
        "author": {"id": row.get::<i64, _>("author_id"), "name": row.get::<String, _>("author_name")},
        "translations": if translation.is_null() { Vec::<Value>::new() } else { vec![translation] },
        "comments": comments
    }})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewBlogComment {
    content: String,
}

pub(crate) async fn store_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(post_id): Path<i64>,
    request: Result<Json<NewBlogComment>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    auth::verify_session_csrf(&headers, &session)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The comment request is invalid.".into()))?;
    let content = request.content.trim();
    if content.is_empty() || content.chars().count() > 5000 {
        return Err(ApiError::BadRequest(
            "The comment must contain 1 to 5000 characters.".into(),
        ));
    }
    let post_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM blog_posts WHERE id = $1 AND status = 'published' \
         AND deleted_at IS NULL AND published_at <= now())",
    )
    .bind(post_id)
    .fetch_one(&state.db)
    .await?;
    if !post_exists {
        return Err(ApiError::NotFound("Blog post not found.".into()));
    }
    let row = sqlx::query(
        "INSERT INTO blog_comments (blog_post_id, user_id, content, status) \
         VALUES ($1, $2, $3, 'pending') RETURNING id, blog_post_id, user_id, content, status, created_at, updated_at",
    )
    .bind(post_id)
    .bind(session.user_id)
    .bind(content)
    .fetch_one(&state.db)
    .await?;
    let mut value = comment_value(row);
    value["user"] = json!({"id": session.user_id, "name": sqlx::query_scalar::<_, String>("SELECT name FROM users WHERE id = $1")
        .bind(session.user_id).fetch_one(&state.db).await?});
    Ok((StatusCode::CREATED, Json(json!({"data": value}))))
}

#[derive(Debug, Deserialize)]
pub(crate) struct AdminCommentFilter {
    status: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

pub(crate) async fn admin_comments(
    State(state): State<AppState>,
    headers: HeaderMap,
    filter: Result<Query<AdminCommentFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The comment filter is invalid.".into()))?;
    if filter
        .status
        .as_deref()
        .is_some_and(|status| !matches!(status, "pending" | "approved" | "rejected"))
    {
        return Err(ApiError::BadRequest(
            "The status filter must be pending, approved, or rejected.".into(),
        ));
    }
    let page = filter.page.unwrap_or(1).max(1);
    let per_page = filter.per_page.unwrap_or(20).clamp(1, MAX_PER_PAGE);
    let offset = page.saturating_sub(1).saturating_mul(per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM blog_comments c WHERE ($1::TEXT IS NULL OR c.status = $1)",
    )
    .bind(&filter.status)
    .fetch_one(&state.db)
    .await?;
    let rows = sqlx::query(
        "SELECT c.id, c.blog_post_id, c.user_id, c.content, c.status, c.created_at, c.updated_at, \
         u.name AS user_name, b.slug AS post_slug, b.status AS post_status \
         FROM blog_comments c JOIN users u ON u.id = c.user_id JOIN blog_posts b ON b.id = c.blog_post_id \
         WHERE ($1::TEXT IS NULL OR c.status = $1) ORDER BY c.created_at DESC, c.id DESC \
         LIMIT $2 OFFSET $3",
    )
    .bind(filter.status)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| {
        let post_slug: String = row.get("post_slug");
        let post_status: String = row.get("post_status");
        let mut comment = comment_value(row);
        comment["post_slug"] = Value::String(post_slug);
        comment["post_status"] = Value::String(post_status);
        comment
    })
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": rows, "meta": {
        "current_page": page,
        "last_page": ((total + per_page - 1) / per_page).max(1),
        "per_page": per_page,
        "total": total
    }})))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModerateCommentRequest {
    status: String,
}

pub(crate) async fn moderate_comment(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<ModerateCommentRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The comment moderation request is invalid.".into()))?;
    if !matches!(request.status.as_str(), "approved" | "rejected") {
        return Err(ApiError::BadRequest(
            "The comment status must be approved or rejected.".into(),
        ));
    }
    let row = sqlx::query(
        "UPDATE blog_comments SET status = $1, updated_at = now() WHERE id = $2 \
         RETURNING id, blog_post_id, user_id, content, status, created_at, updated_at",
    )
    .bind(request.status)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Blog comment not found.".into()))?;
    let mut value = comment_value(row);
    let user_id: i64 = value["user_id"].as_i64().unwrap_or_default();
    value["user"] = json!({"id": user_id, "name": sqlx::query_scalar::<_, String>("SELECT name FROM users WHERE id = $1")
        .bind(user_id).fetch_one(&state.db).await?});
    Ok(Json(json!({"data": value})))
}

fn list_item(row: BlogListRow) -> Value {
    let translation = translation_value(
        row.translation_id,
        row.locale,
        row.title,
        row.summary,
        None,
        row.meta_title,
        row.meta_description,
    );
    json!({
        "id": row.id,
        "slug": row.slug,
        "pillar": row.pillar,
        "featured_image_media_id": row.featured_image_media_id,
        "featured_image_url": row.featured_image_media_id.map(|id| format!("/api/v1/media/{id}")),
        "published_at": row.published_at,
        "author": {"id": row.author_id, "name": row.author_name},
        "translations": if translation.is_null() { Vec::<Value>::new() } else { vec![translation] }
    })
}

fn translation_value(
    id: Option<i64>,
    locale: Option<String>,
    title: Option<String>,
    summary: Option<String>,
    content: Option<String>,
    meta_title: Option<String>,
    meta_description: Option<String>,
) -> Value {
    let Some(id) = id else {
        return Value::Null;
    };
    json!({
        "id": id,
        "locale": locale,
        "title": title,
        "summary": summary,
        "content": content,
        "meta_title": meta_title,
        "meta_description": meta_description
    })
}

fn comment_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "blog_post_id": row.get::<i64, _>("blog_post_id"),
        "user_id": row.get::<i64, _>("user_id"),
        "content": row.get::<String, _>("content"),
        "status": row.get::<String, _>("status"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    })
}
