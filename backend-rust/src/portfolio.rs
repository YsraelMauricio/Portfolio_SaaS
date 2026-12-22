use axum::{
    Json,
    extract::{Path, Query, State, rejection::JsonRejection, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{FromRow, Row};

use crate::{ApiError, AppState, auth, content};

const DEFAULT_LOCALE: &str = "en";

#[derive(Debug, Deserialize)]
pub(crate) struct PublicPortfolioFilter {
    tag: Option<String>,
    locale: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AdminPortfolioFilter {
    locale: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PortfolioTranslationInput {
    locale: String,
    title: String,
    description: String,
    key_result: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewPortfolioProject {
    slug: String,
    technologies: Option<Vec<String>>,
    demo_url: Option<String>,
    repo_url: Option<String>,
    is_this_platform: Option<bool>,
    sort_order: i32,
    translations: Vec<PortfolioTranslationInput>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdatePortfolioProject {
    slug: Option<String>,
    technologies: Option<Vec<String>>,
    demo_url: Option<String>,
    repo_url: Option<String>,
    is_this_platform: Option<bool>,
    sort_order: Option<i32>,
    translations: Option<Vec<PortfolioTranslationInput>>,
}

#[derive(Debug, FromRow)]
struct PortfolioRow {
    id: i64,
    slug: String,
    featured_image_media_id: Option<i64>,
    technologies: Value,
    demo_url: Option<String>,
    repo_url: Option<String>,
    is_this_platform: bool,
    sort_order: i32,
    deleted_at: Option<chrono::NaiveDateTime>,
    created_at: chrono::NaiveDateTime,
    updated_at: chrono::NaiveDateTime,
}

pub(crate) async fn public_projects(
    State(state): State<AppState>,
    filter: Result<Query<PublicPortfolioFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The portfolio filter is invalid.".into()))?;
    let locale = filter.locale.unwrap_or_else(|| DEFAULT_LOCALE.to_owned());
    validate_locale(&locale)?;
    if filter
        .tag
        .as_ref()
        .is_some_and(|tag| tag.trim().is_empty() || tag.chars().count() > 100)
    {
        return Err(ApiError::BadRequest(
            "The technology tag is invalid.".into(),
        ));
    }
    let rows = sqlx::query(
        "SELECT p.id, p.slug, p.featured_image_media_id, p.technologies, p.demo_url, \
         p.repo_url, p.is_this_platform, p.sort_order, p.deleted_at, p.created_at, p.updated_at, \
         t.id AS translation_id, t.locale, t.title, t.description, t.key_result \
         FROM portfolio_projects p LEFT JOIN portfolio_project_translations t \
         ON t.portfolio_project_id = p.id AND t.locale = $1 \
         WHERE p.deleted_at IS NULL AND ($2::TEXT IS NULL OR jsonb_exists(p.technologies, $2)) \
         ORDER BY p.sort_order, p.id",
    )
    .bind(locale)
    .bind(filter.tag)
    .fetch_all(&state.db)
    .await?;
    let data = rows
        .into_iter()
        .map(public_project_value)
        .collect::<Vec<_>>();
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn public_project(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    filter: Result<Query<PublicPortfolioFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The portfolio filter is invalid.".into()))?;
    let locale = filter.locale.unwrap_or_else(|| DEFAULT_LOCALE.to_owned());
    validate_locale(&locale)?;
    let row = sqlx::query(
        "SELECT p.id, p.slug, p.featured_image_media_id, p.technologies, p.demo_url, \
         p.repo_url, p.is_this_platform, p.sort_order, p.deleted_at, p.created_at, p.updated_at, \
         t.id AS translation_id, t.locale, t.title, t.description, t.key_result \
         FROM portfolio_projects p LEFT JOIN portfolio_project_translations t \
         ON t.portfolio_project_id = p.id AND t.locale = $2 \
         WHERE p.slug = $1 AND p.deleted_at IS NULL",
    )
    .bind(slug)
    .bind(locale)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Portfolio project not found.".into()))?;
    Ok(Json(json!({"data": public_project_value(row)})))
}

pub(crate) async fn admin_projects(
    State(state): State<AppState>,
    headers: HeaderMap,
    filter: Result<Query<AdminPortfolioFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The portfolio filter is invalid.".into()))?;
    if let Some(locale) = filter.locale.as_deref() {
        validate_locale(locale)?;
    }
    let rows = sqlx::query_as::<_, PortfolioRow>(
        "SELECT p.id, p.slug, p.featured_image_media_id, p.technologies, p.demo_url, \
         p.repo_url, p.is_this_platform, p.sort_order, p.deleted_at, p.created_at, p.updated_at \
         FROM portfolio_projects p WHERE ($1::TEXT IS NULL OR EXISTS (\
         SELECT 1 FROM portfolio_project_translations t WHERE t.portfolio_project_id = p.id AND t.locale = $1)) \
         ORDER BY p.sort_order, p.id",
    )
    .bind(filter.locale)
    .fetch_all(&state.db)
    .await?;
    let mut data = Vec::with_capacity(rows.len());
    for row in rows {
        data.push(admin_project_value(&state.db, row).await?);
    }
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn admin_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let row = select_admin_project(&state.db, id).await?;
    Ok(Json(
        json!({"data": admin_project_value(&state.db, row).await?}),
    ))
}

pub(crate) async fn create_admin_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewPortfolioProject>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The portfolio project request is invalid.".into()))?;
    let technologies = request.technologies.unwrap_or_default();
    validate_project_fields(
        &request.slug,
        &technologies,
        request.demo_url.as_deref(),
        request.repo_url.as_deref(),
        request.sort_order,
        &request.translations,
    )?;
    let mut tx = state.db.begin().await?;
    let slug_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM portfolio_projects WHERE slug = $1)")
            .bind(&request.slug)
            .fetch_one(&mut *tx)
            .await?;
    if slug_exists {
        return Err(ApiError::Conflict(
            "A portfolio project with this slug already exists.".into(),
        ));
    }
    let technologies = serde_json::to_value(technologies).map_err(|_| ApiError::Internal)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO portfolio_projects (slug, technologies, demo_url, repo_url, is_this_platform, sort_order) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
    )
    .bind(&request.slug)
    .bind(technologies)
    .bind(request.demo_url)
    .bind(request.repo_url)
    .bind(request.is_this_platform.unwrap_or(false))
    .bind(request.sort_order)
    .fetch_one(&mut *tx)
    .await?;
    upsert_translations(&mut tx, id, request.translations).await?;
    tx.commit().await?;
    let row = select_admin_project(&state.db, id).await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": admin_project_value(&state.db, row).await?})),
    ))
}

pub(crate) async fn update_admin_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdatePortfolioProject>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) = request
        .map_err(|_| ApiError::BadRequest("The portfolio project request is invalid.".into()))?;
    if request
        .slug
        .as_ref()
        .is_some_and(|slug| slug.trim().is_empty() || slug.len() > 255)
        || request.sort_order.is_some_and(|sort_order| sort_order < 0)
    {
        return Err(ApiError::BadRequest(
            "The portfolio project fields are invalid.".into(),
        ));
    }
    if let Some(technologies) = request.technologies.as_ref() {
        validate_technologies(technologies)?;
    }
    if let Some(demo_url) = request.demo_url.as_deref() {
        validate_optional_url(Some(demo_url))?;
    }
    if let Some(repo_url) = request.repo_url.as_deref() {
        validate_optional_url(Some(repo_url))?;
    }
    if let Some(translations) = request.translations.as_ref() {
        validate_translations(translations)?;
    }
    let mut tx = state.db.begin().await?;
    let exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM portfolio_projects WHERE id = $1)")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if !exists {
        return Err(ApiError::NotFound("Portfolio project not found.".into()));
    }
    if let Some(slug) = request.slug.as_ref() {
        let slug_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM portfolio_projects WHERE slug = $1 AND id <> $2)",
        )
        .bind(slug)
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
        if slug_exists {
            return Err(ApiError::Conflict(
                "A portfolio project with this slug already exists.".into(),
            ));
        }
    }
    let technologies = request
        .technologies
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| ApiError::Internal)?;
    sqlx::query(
        "UPDATE portfolio_projects SET slug = COALESCE($1, slug), \
         technologies = COALESCE($2, technologies), demo_url = COALESCE($3, demo_url), \
         repo_url = COALESCE($4, repo_url), is_this_platform = COALESCE($5, is_this_platform), \
         sort_order = COALESCE($6, sort_order), updated_at = now() WHERE id = $7",
    )
    .bind(request.slug)
    .bind(technologies)
    .bind(request.demo_url)
    .bind(request.repo_url)
    .bind(request.is_this_platform)
    .bind(request.sort_order)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    if let Some(translations) = request.translations {
        upsert_translations(&mut tx, id, translations).await?;
    }
    tx.commit().await?;
    let row = select_admin_project(&state.db, id).await?;
    Ok(Json(
        json!({"data": admin_project_value(&state.db, row).await?}),
    ))
}

pub(crate) async fn delete_admin_project(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let result = sqlx::query(
        "UPDATE portfolio_projects SET deleted_at = now(), updated_at = now() \
         WHERE id = $1 AND deleted_at IS NULL",
    )
    .bind(id)
    .execute(&state.db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(ApiError::NotFound("Portfolio project not found.".into()));
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn select_admin_project(pool: &sqlx::PgPool, id: i64) -> Result<PortfolioRow, ApiError> {
    sqlx::query_as::<_, PortfolioRow>(
        "SELECT id, slug, featured_image_media_id, technologies, demo_url, repo_url, \
         is_this_platform, sort_order, deleted_at, created_at, updated_at \
         FROM portfolio_projects WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| ApiError::NotFound("Portfolio project not found.".into()))
}

async fn admin_project_value(pool: &sqlx::PgPool, row: PortfolioRow) -> Result<Value, ApiError> {
    let translations = sqlx::query(
        "SELECT id, locale, title, description, key_result FROM portfolio_project_translations \
         WHERE portfolio_project_id = $1 ORDER BY locale",
    )
    .bind(row.id)
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(translation_value)
    .collect::<Vec<_>>();
    Ok(project_value(row, translations))
}

async fn upsert_translations(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: i64,
    translations: Vec<PortfolioTranslationInput>,
) -> Result<(), ApiError> {
    for translation in translations {
        sqlx::query(
            "INSERT INTO portfolio_project_translations (portfolio_project_id, locale, title, description, key_result) \
             VALUES ($1, $2, $3, $4, $5) ON CONFLICT (portfolio_project_id, locale) \
             DO UPDATE SET title = EXCLUDED.title, description = EXCLUDED.description, \
             key_result = EXCLUDED.key_result, updated_at = now()",
        )
        .bind(project_id)
        .bind(translation.locale)
        .bind(translation.title)
        .bind(translation.description)
        .bind(translation.key_result)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

fn public_project_value(row: sqlx::postgres::PgRow) -> Value {
    let translation_id: Option<i64> = row.try_get("translation_id").ok().flatten();
    let translations = translation_id
        .map(|_| {
            vec![json!({
                "id": translation_id,
                "locale": row.try_get::<Option<String>, _>("locale").ok().flatten(),
                "title": row.try_get::<Option<String>, _>("title").ok().flatten(),
                "description": row.try_get::<Option<String>, _>("description").ok().flatten(),
                "key_result": row.try_get::<Option<String>, _>("key_result").ok().flatten()
            })]
        })
        .unwrap_or_default();
    let row = PortfolioRow {
        id: row.get("id"),
        slug: row.get("slug"),
        featured_image_media_id: row.get("featured_image_media_id"),
        technologies: row.get("technologies"),
        demo_url: row.get("demo_url"),
        repo_url: row.get("repo_url"),
        is_this_platform: row.get("is_this_platform"),
        sort_order: row.get("sort_order"),
        deleted_at: row.get("deleted_at"),
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
    };
    project_value(row, translations)
}

fn project_value(row: PortfolioRow, translations: Vec<Value>) -> Value {
    json!({
        "id": row.id,
        "slug": row.slug,
        "featured_image_media_id": row.featured_image_media_id,
        "featured_image_url": row.featured_image_media_id.map(|id| format!("/api/v1/media/{id}")),
        "technologies": row.technologies,
        "demo_url": row.demo_url,
        "repo_url": row.repo_url,
        "is_this_platform": row.is_this_platform,
        "sort_order": row.sort_order,
        "deleted_at": row.deleted_at,
        "created_at": row.created_at,
        "updated_at": row.updated_at,
        "translations": translations
    })
}

fn translation_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "locale": row.get::<String, _>("locale"),
        "title": row.get::<String, _>("title"),
        "description": row.get::<String, _>("description"),
        "key_result": row.get::<Option<String>, _>("key_result")
    })
}

fn validate_project_fields(
    slug: &str,
    technologies: &[String],
    demo_url: Option<&str>,
    repo_url: Option<&str>,
    sort_order: i32,
    translations: &[PortfolioTranslationInput],
) -> Result<(), ApiError> {
    if slug.trim().is_empty() || slug.len() > 255 || sort_order < 0 {
        return Err(ApiError::BadRequest(
            "The portfolio project fields are invalid.".into(),
        ));
    }
    validate_technologies(technologies)?;
    validate_optional_url(demo_url)?;
    validate_optional_url(repo_url)?;
    validate_translations(translations)
}

fn validate_technologies(technologies: &[String]) -> Result<(), ApiError> {
    if technologies.len() > 100
        || technologies
            .iter()
            .any(|technology| technology.trim().is_empty() || technology.chars().count() > 100)
    {
        return Err(ApiError::BadRequest(
            "Technologies must contain at most 100 non-empty strings of at most 100 characters."
                .into(),
        ));
    }
    Ok(())
}

fn validate_optional_url(value: Option<&str>) -> Result<(), ApiError> {
    if value.is_some_and(|url| !content::valid_external_url(url) || url.len() > 2048) {
        return Err(ApiError::BadRequest(
            "Portfolio links must be valid HTTP(S) URLs no longer than 2048 characters.".into(),
        ));
    }
    Ok(())
}

fn validate_translations(translations: &[PortfolioTranslationInput]) -> Result<(), ApiError> {
    if translations.is_empty() || translations.len() > 20 {
        return Err(ApiError::BadRequest(
            "Provide between 1 and 20 portfolio translations.".into(),
        ));
    }
    let mut locales = std::collections::HashSet::with_capacity(translations.len());
    for translation in translations {
        if translation.locale.trim().is_empty()
            || translation.locale.len() > 5
            || !locales.insert(&translation.locale)
            || translation.title.trim().is_empty()
            || translation.title.chars().count() > 255
            || translation.description.trim().is_empty()
            || translation
                .key_result
                .as_ref()
                .is_some_and(|result| result.chars().count() > 255)
        {
            return Err(ApiError::BadRequest(
                "The portfolio translations are invalid.".into(),
            ));
        }
    }
    Ok(())
}

fn validate_locale(locale: &str) -> Result<(), ApiError> {
    if locale.trim().is_empty() || locale.len() > 5 {
        return Err(ApiError::BadRequest(
            "The locale parameter is invalid.".into(),
        ));
    }
    Ok(())
}
