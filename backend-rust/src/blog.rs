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

#[derive(Debug, Deserialize)]
pub(crate) struct AdminPostFilter {
    locale: Option<String>,
    page: Option<i64>,
    per_page: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BlogTranslationInput {
    locale: String,
    title: String,
    summary: String,
    content: String,
    meta_title: Option<String>,
    meta_description: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewAdminBlogPost {
    slug: String,
    pillar: String,
    status: String,
    published_at: Option<chrono::NaiveDateTime>,
    translations: Vec<BlogTranslationInput>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateAdminBlogPost {
    slug: Option<String>,
    pillar: Option<String>,
    status: Option<String>,
    published_at: Option<chrono::NaiveDateTime>,
    translations: Option<Vec<BlogTranslationInput>>,
}

#[derive(Debug, FromRow)]
struct AdminPostRow {
    id: i64,
    author_id: i64,
    author_name: String,
    slug: String,
    pillar: String,
    featured_image_media_id: Option<i64>,
    status: String,
    published_at: Option<chrono::NaiveDateTime>,
    deleted_at: Option<chrono::NaiveDateTime>,
    created_at: chrono::NaiveDateTime,
    updated_at: chrono::NaiveDateTime,
}

pub(crate) async fn admin_posts(
    State(state): State<AppState>,
    headers: HeaderMap,
    filter: Result<Query<AdminPostFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The blog filter is invalid.".into()))?;
    if filter
        .locale
        .as_ref()
        .is_some_and(|locale| locale.is_empty() || locale.len() > 5)
    {
        return Err(ApiError::BadRequest(
            "The locale parameter is invalid.".into(),
        ));
    }
    let page = filter.page.unwrap_or(1).max(1);
    let per_page = filter.per_page.unwrap_or(20).clamp(1, MAX_PER_PAGE);
    let offset = page.saturating_sub(1).saturating_mul(per_page);
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM blog_posts b WHERE ($1::TEXT IS NULL OR EXISTS (\
         SELECT 1 FROM blog_post_translations t WHERE t.blog_post_id = b.id AND t.locale = $1))",
    )
    .bind(&filter.locale)
    .fetch_one(&state.db)
    .await?;
    let rows = sqlx::query_as::<_, AdminPostRow>(
        "SELECT b.id, b.author_id, u.name AS author_name, b.slug, b.pillar, \
         b.featured_image_media_id, b.status, b.published_at, b.deleted_at, b.created_at, b.updated_at \
         FROM blog_posts b JOIN users u ON u.id = b.author_id \
         WHERE ($1::TEXT IS NULL OR EXISTS (SELECT 1 FROM blog_post_translations t \
         WHERE t.blog_post_id = b.id AND t.locale = $1)) \
         ORDER BY b.created_at DESC, b.id DESC LIMIT $2 OFFSET $3",
    )
    .bind(filter.locale)
    .bind(per_page)
    .bind(offset)
    .fetch_all(&state.db)
    .await?;
    let mut data = Vec::with_capacity(rows.len());
    for row in rows {
        data.push(admin_post_value(&state.db, row, false).await?);
    }
    Ok(Json(json!({"data": data, "meta": {
        "current_page": page,
        "last_page": ((total + per_page - 1) / per_page).max(1),
        "per_page": per_page,
        "total": total
    }})))
}

pub(crate) async fn admin_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let row = select_admin_post(&state.db, id).await?;
    Ok(Json(
        json!({"data": admin_post_value(&state.db, row, true).await?}),
    ))
}

pub(crate) async fn create_admin_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewAdminBlogPost>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The blog post request is invalid.".into()))?;
    validate_post_fields(
        &request.slug,
        &request.pillar,
        &request.status,
        &request.translations,
    )?;
    let mut tx = state.db.begin().await?;
    let slug_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM blog_posts WHERE slug = $1)")
            .bind(&request.slug)
            .fetch_one(&mut *tx)
            .await?;
    if slug_exists {
        return Err(ApiError::Conflict(
            "A blog post with this slug already exists.".into(),
        ));
    }
    let row = sqlx::query(
        "INSERT INTO blog_posts (author_id, slug, pillar, status, published_at) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(admin.user_id)
    .bind(&request.slug)
    .bind(&request.pillar)
    .bind(&request.status)
    .bind(
        request
            .published_at
            .unwrap_or_else(|| chrono::Utc::now().naive_utc()),
    )
    .fetch_one(&mut *tx)
    .await?;
    let id: i64 = row.get("id");
    upsert_translations(&mut tx, id, request.translations).await?;
    tx.commit().await?;
    let row = select_admin_post(&state.db, id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": admin_post_value(&state.db, row, false).await?})),
    ))
}

pub(crate) async fn update_admin_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdateAdminBlogPost>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The blog post request is invalid.".into()))?;
    if request
        .slug
        .as_ref()
        .is_some_and(|slug| slug.trim().is_empty() || slug.len() > 255)
        || request
            .pillar
            .as_ref()
            .is_some_and(|pillar| !valid_pillar(pillar))
        || request
            .status
            .as_ref()
            .is_some_and(|status| !matches!(status.as_str(), "draft" | "published"))
    {
        return Err(ApiError::BadRequest(
            "The blog post fields are invalid.".into(),
        ));
    }
    if let Some(translations) = &request.translations {
        validate_translations(translations)?;
    }
    let mut tx = state.db.begin().await?;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM blog_posts WHERE id = $1)")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if !exists {
        return Err(ApiError::NotFound("Blog post not found.".into()));
    }
    if let Some(slug) = request.slug.as_ref() {
        let slug_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM blog_posts WHERE slug = $1 AND id <> $2)",
        )
        .bind(slug)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if slug_exists {
            return Err(ApiError::Conflict(
                "A blog post with this slug already exists.".into(),
            ));
        }
    }
    sqlx::query(
        "UPDATE blog_posts SET slug = COALESCE($1, slug), pillar = COALESCE($2, pillar), \
         status = COALESCE($3, status), published_at = COALESCE($4, published_at), updated_at = now() \
         WHERE id = $5",
    )
    .bind(request.slug)
    .bind(request.pillar)
    .bind(request.status)
    .bind(request.published_at)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if let Some(translations) = request.translations {
        upsert_translations(&mut tx, id, translations).await?;
    }
    tx.commit().await?;
    let row = select_admin_post(&state.db, id).await?;
    Ok(Json(
        json!({"data": admin_post_value(&state.db, row, false).await?}),
    ))
}

pub(crate) async fn delete_admin_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let result = sqlx::query(
        "UPDATE blog_posts SET deleted_at = now(), updated_at = now() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound("Blog post not found.".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn select_admin_post(pool: &sqlx::PgPool, id: i64) -> Result<AdminPostRow, ApiError> {
    sqlx::query_as::<_, AdminPostRow>(
        "SELECT b.id, b.author_id, u.name AS author_name, b.slug, b.pillar, \
         b.featured_image_media_id, b.status, b.published_at, b.deleted_at, b.created_at, b.updated_at \
         FROM blog_posts b JOIN users u ON u.id = b.author_id WHERE b.id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::NotFound("Blog post not found.".into()))
}

async fn admin_post_value(
    pool: &sqlx::PgPool,
    row: AdminPostRow,
    include_comments: bool,
) -> Result<Value, ApiError> {
    let translations = sqlx::query(
        "SELECT id, locale, title, summary, content, meta_title, meta_description \
         FROM blog_post_translations WHERE blog_post_id = $1 ORDER BY locale",
    )
    .bind(row.id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|translation| {
        json!({
            "id": translation.get::<i64, _>("id"),
            "locale": translation.get::<String, _>("locale"),
            "title": translation.get::<String, _>("title"),
            "summary": translation.get::<String, _>("summary"),
            "content": translation.get::<String, _>("content"),
            "meta_title": translation.get::<Option<String>, _>("meta_title"),
            "meta_description": translation.get::<Option<String>, _>("meta_description")
        })
    })
    .collect::<Vec<_>>();
    let mut value = json!({
        "id": row.id,
        "author_id": row.author_id,
        "author": {"id": row.author_id, "name": row.author_name},
        "slug": row.slug,
        "pillar": row.pillar,
        "featured_image_media_id": row.featured_image_media_id,
        "featured_image_url": row.featured_image_media_id.map(|id| format!("/api/v1/media/{id}")),
        "status": row.status,
        "published_at": row.published_at,
        "deleted_at": row.deleted_at,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "translations": translations
    });
    if include_comments {
        let comments = sqlx::query(
            "SELECT c.id, c.blog_post_id, c.user_id, c.content, c.status, c.created_at, c.updated_at, u.name AS user_name \
             FROM blog_comments c JOIN users u ON u.id = c.user_id WHERE c.blog_post_id = $1 \
             ORDER BY c.created_at DESC, c.id DESC",
        )
        .bind(row.id)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|comment| {
            let mut value = comment_value(comment);
            value["user"] = json!({"id": value["user_id"], "name": value["user_name"]});
            value.as_object_mut().unwrap().remove("user_name");
            value
        })
        .collect::<Vec<_>>();
        value["comments"] = json!(comments);
    }
    Ok(value)
}

fn validate_post_fields(
    slug: &str,
    pillar: &str,
    status: &str,
    translations: &[BlogTranslationInput],
) -> Result<(), ApiError> {
    if slug.trim().is_empty()
        || slug.len() > 255
        || !valid_pillar(pillar)
        || !matches!(status, "draft" | "published")
    {
        return Err(ApiError::BadRequest(
            "The blog post fields are invalid.".into(),
        ));
    }
    validate_translations(translations)
}

fn valid_pillar(pillar: &str) -> bool {
    matches!(
        pillar,
        "case_study" | "educational" | "applied_ai" | "tutorial"
    )
}

fn validate_translations(translations: &[BlogTranslationInput]) -> Result<(), ApiError> {
    if translations.is_empty() || translations.len() > 20 {
        return Err(ApiError::BadRequest(
            "Provide between 1 and 20 blog translations.".into(),
        ));
    }
    let mut locales = std::collections::HashSet::with_capacity(translations.len());
    for translation in translations {
        if translation.locale.trim().is_empty()
            || translation.locale.len() > 5
            || !locales.insert(&translation.locale)
            || translation.title.trim().is_empty()
            || translation.title.chars().count() > 255
            || translation.summary.trim().is_empty()
            || translation.content.trim().is_empty()
            || translation
                .meta_title
                .as_ref()
                .is_some_and(|value| value.chars().count() > 255)
            || translation
                .meta_description
                .as_ref()
                .is_some_and(|value| value.chars().count() > 255)
        {
            return Err(ApiError::BadRequest(
                "The blog translations are invalid.".into(),
            ));
        }
    }
    Ok(())
}

async fn upsert_translations(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    post_id: i64,
    translations: Vec<BlogTranslationInput>,
) -> Result<(), ApiError> {
    for translation in translations {
        sqlx::query(
            "INSERT INTO blog_post_translations \
             (blog_post_id, locale, title, summary, content, meta_title, meta_description) \
             VALUES ($1, $2, $3, $4, $5, $6, $7) \
             ON CONFLICT (blog_post_id, locale) DO UPDATE SET title = EXCLUDED.title, \
             summary = EXCLUDED.summary, content = EXCLUDED.content, meta_title = EXCLUDED.meta_title, \
             meta_description = EXCLUDED.meta_description, updated_at = now()",
        )
        .bind(post_id)
        .bind(translation.locale)
        .bind(translation.title)
        .bind(translation.summary)
        .bind(translation.content)
        .bind(translation.meta_title)
        .bind(translation.meta_description)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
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
