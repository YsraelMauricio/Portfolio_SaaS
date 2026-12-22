use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth, quotes};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewCategory {
    name: String,
    slug: String,
    bolivia_only: Option<bool>,
    sort_order: i32,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateCategory {
    name: Option<String>,
    slug: Option<String>,
    bolivia_only: Option<bool>,
    sort_order: Option<i32>,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewProductType {
    service_category_id: i64,
    name: String,
    slug: String,
    base_price_usd: Value,
    base_days_min: i32,
    base_days_max: i32,
    is_floor_not_ceiling: Option<bool>,
    sort_order: i32,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateProductType {
    service_category_id: Option<i64>,
    name: Option<String>,
    slug: Option<String>,
    base_price_usd: Option<Value>,
    base_days_min: Option<i32>,
    base_days_max: Option<i32>,
    is_floor_not_ceiling: Option<bool>,
    sort_order: Option<i32>,
    active: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewModifierGroup {
    product_type_id: Option<i64>,
    name: String,
    allows_multiple: bool,
    sort_order: i32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateModifierGroup {
    #[serde(default, deserialize_with = "deserialize_nullable")]
    product_type_id: Option<Option<i64>>,
    name: Option<String>,
    allows_multiple: Option<bool>,
    sort_order: Option<i32>,
}

fn deserialize_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NewModifier {
    modifier_group_id: i64,
    name: String,
    price_impact_usd: Value,
    time_impact_days: i32,
    impact_type: String,
    sort_order: i32,
    active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct UpdateModifier {
    modifier_group_id: Option<i64>,
    name: Option<String>,
    price_impact_usd: Option<Value>,
    time_impact_days: Option<i32>,
    impact_type: Option<String>,
    sort_order: Option<i32>,
    active: Option<bool>,
    reason: Option<String>,
}

pub(crate) async fn categories(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT c.id, c.name, c.slug, c.bolivia_only, c.sort_order, c.active, c.created_at, c.updated_at, \
         COUNT(pt.id) AS product_types_count FROM service_categories c \
         LEFT JOIN product_types pt ON pt.service_category_id = c.id \
         GROUP BY c.id ORDER BY c.sort_order, c.id",
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(category_value)
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": rows})))
}

pub(crate) async fn create_category(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewCategory>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "category")?;
    validate_name_slug(&request.name, &request.slug, request.sort_order)?;
    if slug_taken(&state, "service_categories", &request.slug, None).await? {
        return Err(ApiError::Conflict(
            "The category slug is already in use.".into(),
        ));
    }
    let row = sqlx::query(
        "INSERT INTO service_categories (name, slug, bolivia_only, sort_order, active) \
         VALUES ($1, $2, $3, $4, $5) RETURNING id, name, slug, bolivia_only, sort_order, active, created_at, updated_at",
    )
    .bind(request.name.trim())
    .bind(request.slug.trim())
    .bind(request.bolivia_only.unwrap_or(false))
    .bind(request.sort_order)
    .bind(request.active.unwrap_or(true))
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": category_value(row)})),
    ))
}

pub(crate) async fn update_category(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdateCategory>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "category")?;
    validate_partial_name_slug(
        request.name.as_deref(),
        request.slug.as_deref(),
        request.sort_order,
    )?;
    if let Some(slug) = request.slug.as_deref()
        && slug_taken(&state, "service_categories", slug, Some(id)).await?
    {
        return Err(ApiError::Conflict(
            "The category slug is already in use.".into(),
        ));
    }
    let row = sqlx::query(
        "UPDATE service_categories SET name = COALESCE($1, name), slug = COALESCE($2, slug), \
         bolivia_only = COALESCE($3, bolivia_only), sort_order = COALESCE($4, sort_order), \
         active = COALESCE($5, active), updated_at = now() WHERE id = $6 \
         RETURNING id, name, slug, bolivia_only, sort_order, active, created_at, updated_at",
    )
    .bind(request.name.map(|name| name.trim().to_owned()))
    .bind(request.slug.map(|slug| slug.trim().to_owned()))
    .bind(request.bolivia_only)
    .bind(request.sort_order)
    .bind(request.active)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Service category not found.".into()))?;
    Ok(Json(json!({"data": category_value(row)})))
}

pub(crate) async fn product_types(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT pt.id, pt.service_category_id, pt.name, pt.slug, pt.base_price_usd, \
         pt.base_days_min, pt.base_days_max, pt.is_floor_not_ceiling, pt.sort_order, pt.active, \
         pt.created_at, pt.updated_at, c.name AS category_name FROM product_types pt \
         JOIN service_categories c ON c.id = pt.service_category_id ORDER BY pt.sort_order, pt.id",
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(product_type_value)
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": rows})))
}

pub(crate) async fn create_product_type(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewProductType>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "product type")?;
    let price = parse_decimal(&request.base_price_usd)?;
    validate_name_slug(&request.name, &request.slug, request.sort_order)?;
    validate_quote_values(price, request.base_days_min, request.base_days_max)?;
    if !exists(&state, "service_categories", request.service_category_id).await? {
        return Err(ApiError::BadRequest(
            "The selected service category is invalid.".into(),
        ));
    }
    if slug_taken(&state, "product_types", &request.slug, None).await? {
        return Err(ApiError::Conflict(
            "The product type slug is already in use.".into(),
        ));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO product_types (service_category_id, name, slug, base_price_usd, base_days_min, \
         base_days_max, is_floor_not_ceiling, sort_order, active) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(request.service_category_id)
    .bind(request.name.trim())
    .bind(request.slug.trim())
    .bind(price)
    .bind(request.base_days_min)
    .bind(request.base_days_max)
    .bind(request.is_floor_not_ceiling.unwrap_or(false))
    .bind(request.sort_order)
    .bind(request.active.unwrap_or(true))
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": select_product_type(&state, id).await?})),
    ))
}

pub(crate) async fn update_product_type(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdateProductType>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "product type")?;
    validate_partial_name_slug(
        request.name.as_deref(),
        request.slug.as_deref(),
        request.sort_order,
    )?;
    let price = request
        .base_price_usd
        .as_ref()
        .map(parse_decimal)
        .transpose()?;
    if price.is_some_and(|price| price < Decimal::ZERO)
        || request.base_days_min.is_some_and(|days| days < 1)
        || request.base_days_max.is_some_and(|days| days < 1)
    {
        return Err(ApiError::BadRequest(
            "The product type price or schedule is invalid.".into(),
        ));
    }
    if let Some(category_id) = request.service_category_id
        && !exists(&state, "service_categories", category_id).await?
    {
        return Err(ApiError::BadRequest(
            "The selected service category is invalid.".into(),
        ));
    }
    if let Some(slug) = request.slug.as_deref()
        && slug_taken(&state, "product_types", slug, Some(id)).await?
    {
        return Err(ApiError::Conflict(
            "The product type slug is already in use.".into(),
        ));
    }
    let current = select_product_type(&state, id).await?;
    let days_min = request
        .base_days_min
        .unwrap_or(current["base_days_min"].as_i64().unwrap_or(1) as i32);
    let days_max = request
        .base_days_max
        .unwrap_or(current["base_days_max"].as_i64().unwrap_or(1) as i32);
    if days_max < days_min {
        return Err(ApiError::BadRequest(
            "base_days_max must be greater than or equal to base_days_min.".into(),
        ));
    }
    sqlx::query(
        "UPDATE product_types SET service_category_id = COALESCE($1, service_category_id), \
         name = COALESCE($2, name), slug = COALESCE($3, slug), base_price_usd = COALESCE($4, base_price_usd), \
         base_days_min = COALESCE($5, base_days_min), base_days_max = COALESCE($6, base_days_max), \
         is_floor_not_ceiling = COALESCE($7, is_floor_not_ceiling), sort_order = COALESCE($8, sort_order), \
         active = COALESCE($9, active), updated_at = now() WHERE id = $10",
    )
    .bind(request.service_category_id)
    .bind(request.name.map(|name| name.trim().to_owned()))
    .bind(request.slug.map(|slug| slug.trim().to_owned()))
    .bind(price)
    .bind(request.base_days_min)
    .bind(request.base_days_max)
    .bind(request.is_floor_not_ceiling)
    .bind(request.sort_order)
    .bind(request.active)
    .bind(id)
    .execute(&state.db)
    .await?;
    Ok(Json(
        json!({"data": select_product_type(&state, id).await?}),
    ))
}

pub(crate) async fn modifier_groups(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let groups = sqlx::query(
        "SELECT id, product_type_id, name, allows_multiple, sort_order, created_at, updated_at \
         FROM modifier_groups ORDER BY sort_order, id",
    )
    .fetch_all(&state.db)
    .await?;
    let mut data = Vec::with_capacity(groups.len());
    for group in groups {
        data.push(modifier_group_value(&state, group).await?);
    }
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn create_modifier_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewModifierGroup>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "modifier group")?;
    validate_name_slug(&request.name, "unused", request.sort_order)?;
    if let Some(product_type_id) = request.product_type_id
        && !exists(&state, "product_types", product_type_id).await?
    {
        return Err(ApiError::BadRequest(
            "The selected product type is invalid.".into(),
        ));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO modifier_groups (product_type_id, name, allows_multiple, sort_order) \
         VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(request.product_type_id)
    .bind(request.name.trim())
    .bind(request.allows_multiple)
    .bind(request.sort_order)
    .fetch_one(&state.db)
    .await?;
    let row = sqlx::query(
        "SELECT id, product_type_id, name, allows_multiple, sort_order, created_at, updated_at \
         FROM modifier_groups WHERE id = $1",
    )
    .bind(id)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": modifier_group_value(&state, row).await?})),
    ))
}

pub(crate) async fn update_modifier_group(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdateModifierGroup>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "modifier group")?;
    if request
        .name
        .as_ref()
        .is_some_and(|name| name.trim().is_empty() || name.chars().count() > 255)
        || request.sort_order.is_some_and(|value| value < 0)
    {
        return Err(ApiError::BadRequest(
            "The modifier group fields are invalid.".into(),
        ));
    }
    if let Some(Some(product_type_id)) = request.product_type_id
        && !exists(&state, "product_types", product_type_id).await?
    {
        return Err(ApiError::BadRequest(
            "The selected product type is invalid.".into(),
        ));
    }
    let row = sqlx::query(
        "UPDATE modifier_groups SET product_type_id = CASE WHEN $1 THEN $2 ELSE product_type_id END, \
         name = COALESCE($3, name), allows_multiple = COALESCE($4, allows_multiple), \
         sort_order = COALESCE($5, sort_order), updated_at = now() WHERE id = $6 \
         RETURNING id, product_type_id, name, allows_multiple, sort_order, created_at, updated_at",
    )
    .bind(request.product_type_id.is_some())
    .bind(request.product_type_id.flatten())
    .bind(request.name.map(|name| name.trim().to_owned()))
    .bind(request.allows_multiple)
    .bind(request.sort_order)
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Modifier group not found.".into()))?;
    Ok(Json(
        json!({"data": modifier_group_value(&state, row).await?}),
    ))
}

pub(crate) async fn modifiers(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT m.id, m.modifier_group_id, m.name, m.price_impact_usd, m.time_impact_days, \
         m.impact_type, m.sort_order, m.active, m.created_at, m.updated_at, g.name AS group_name, \
         g.product_type_id, g.allows_multiple FROM modifiers m JOIN modifier_groups g \
         ON g.id = m.modifier_group_id ORDER BY m.sort_order, m.id",
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(modifier_value)
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": rows})))
}

pub(crate) async fn create_modifier(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<NewModifier>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let _admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "modifier")?;
    let price = parse_decimal(&request.price_impact_usd)?;
    validate_name_slug(&request.name, "unused", request.sort_order)?;
    validate_impact(&request.impact_type)?;
    if !exists(&state, "modifier_groups", request.modifier_group_id).await? {
        return Err(ApiError::BadRequest(
            "The selected modifier group is invalid.".into(),
        ));
    }
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO modifiers (modifier_group_id, name, price_impact_usd, time_impact_days, \
         impact_type, sort_order, active) VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
    )
    .bind(request.modifier_group_id)
    .bind(request.name.trim())
    .bind(price)
    .bind(request.time_impact_days)
    .bind(request.impact_type)
    .bind(request.sort_order)
    .bind(request.active)
    .fetch_one(&state.db)
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({"data": select_modifier(&state, id).await?})),
    ))
}

pub(crate) async fn update_modifier(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
    request: Result<Json<UpdateModifier>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let admin = admin_write_auth(&state, &headers).await?;
    let Json(request) = parse_request(request, "modifier")?;
    if request
        .name
        .as_ref()
        .is_some_and(|name| name.trim().is_empty() || name.chars().count() > 255)
        || request.sort_order.is_some_and(|value| value < 0)
        || request
            .reason
            .as_ref()
            .is_some_and(|reason| reason.chars().count() > 1000)
    {
        return Err(ApiError::BadRequest(
            "The modifier fields are invalid.".into(),
        ));
    }
    if let Some(impact_type) = request.impact_type.as_deref() {
        validate_impact(impact_type)?;
    }
    if let Some(group_id) = request.modifier_group_id
        && !exists(&state, "modifier_groups", group_id).await?
    {
        return Err(ApiError::BadRequest(
            "The selected modifier group is invalid.".into(),
        ));
    }
    let price = request
        .price_impact_usd
        .as_ref()
        .map(parse_decimal)
        .transpose()?;
    let current = sqlx::query(
        "SELECT modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, \
         sort_order, active FROM modifiers WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Modifier not found.".into()))?;
    let old_price: Decimal = current.get("price_impact_usd");
    let old_time: i32 = current.get("time_impact_days");
    let mut tx = state.db.begin().await?;
    if let Some(new_price) = price
        && new_price != old_price
    {
        add_price_history(
            &mut tx,
            id,
            admin.user_id,
            old_price,
            new_price,
            request.reason.as_deref(),
        )
        .await?;
    }
    if let Some(new_time) = request.time_impact_days
        && new_time != old_time
    {
        add_price_history(
            &mut tx,
            id,
            admin.user_id,
            Decimal::from(old_time),
            Decimal::from(new_time),
            request.reason.as_deref(),
        )
        .await?;
    }
    sqlx::query(
        "UPDATE modifiers SET modifier_group_id = COALESCE($1, modifier_group_id), \
         name = COALESCE($2, name), price_impact_usd = COALESCE($3, price_impact_usd), \
         time_impact_days = COALESCE($4, time_impact_days), impact_type = COALESCE($5, impact_type), \
         sort_order = COALESCE($6, sort_order), active = COALESCE($7, active), updated_at = now() \
         WHERE id = $8",
    )
    .bind(request.modifier_group_id)
    .bind(request.name.map(|name| name.trim().to_owned()))
    .bind(price)
    .bind(request.time_impact_days)
    .bind(request.impact_type)
    .bind(request.sort_order)
    .bind(request.active)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"data": select_modifier(&state, id).await?})))
}

async fn admin_write_auth(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<auth::AdminSession, ApiError> {
    let admin = auth::require_admin_2fa(state, headers).await?;
    auth::verify_admin_csrf(headers, &admin)?;
    Ok(admin)
}

fn parse_request<T>(
    request: Result<Json<T>, JsonRejection>,
    field: &str,
) -> Result<Json<T>, ApiError> {
    request.map_err(|_| ApiError::BadRequest(format!("The {field} request is invalid.")))
}

async fn exists(state: &AppState, table: &str, id: i64) -> Result<bool, ApiError> {
    let result = match table {
        "service_categories" => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM service_categories WHERE id = $1)",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?
        }
        "product_types" => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM product_types WHERE id = $1)",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?
        }
        "modifier_groups" => {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM modifier_groups WHERE id = $1)",
            )
            .bind(id)
            .fetch_one(&state.db)
            .await?
        }
        _ => return Err(ApiError::Internal),
    };
    Ok(result)
}

async fn slug_taken(
    state: &AppState,
    table: &str,
    slug: &str,
    except_id: Option<i64>,
) -> Result<bool, ApiError> {
    let result = match table {
        "service_categories" => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM service_categories WHERE slug = $1 AND ($2::BIGINT IS NULL OR id <> $2))",
        )
        .bind(slug.trim())
        .bind(except_id)
        .fetch_one(&state.db)
        .await?,
        "product_types" => sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM product_types WHERE slug = $1 AND ($2::BIGINT IS NULL OR id <> $2))",
        )
        .bind(slug.trim())
        .bind(except_id)
        .fetch_one(&state.db)
        .await?,
        _ => return Err(ApiError::Internal),
    };
    Ok(result)
}

async fn select_product_type(state: &AppState, id: i64) -> Result<Value, ApiError> {
    let row = sqlx::query(
        "SELECT pt.id, pt.service_category_id, pt.name, pt.slug, pt.base_price_usd, \
         pt.base_days_min, pt.base_days_max, pt.is_floor_not_ceiling, pt.sort_order, pt.active, \
         pt.created_at, pt.updated_at, c.name AS category_name FROM product_types pt \
         JOIN service_categories c ON c.id = pt.service_category_id WHERE pt.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Product type not found.".into()))?;
    Ok(product_type_value(row))
}

async fn select_modifier(state: &AppState, id: i64) -> Result<Value, ApiError> {
    let row = sqlx::query(
        "SELECT m.id, m.modifier_group_id, m.name, m.price_impact_usd, m.time_impact_days, \
         m.impact_type, m.sort_order, m.active, m.created_at, m.updated_at, g.name AS group_name, \
         g.product_type_id, g.allows_multiple FROM modifiers m JOIN modifier_groups g \
         ON g.id = m.modifier_group_id WHERE m.id = $1",
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Modifier not found.".into()))?;
    Ok(modifier_value(row))
}

async fn modifier_group_value(
    state: &AppState,
    row: sqlx::postgres::PgRow,
) -> Result<Value, ApiError> {
    let group_id: i64 = row.get("id");
    let modifiers = sqlx::query(
        "SELECT id, modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, \
         sort_order, active, created_at, updated_at FROM modifiers WHERE modifier_group_id = $1 \
         ORDER BY sort_order, id",
    )
    .bind(group_id)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|modifier| json!({
        "id": modifier.get::<i64, _>("id"),
        "modifier_group_id": modifier.get::<i64, _>("modifier_group_id"),
        "name": modifier.get::<String, _>("name"),
        "price_impact_usd": quotes::decimal_number(modifier.get::<Decimal, _>("price_impact_usd")),
        "time_impact_days": modifier.get::<i32, _>("time_impact_days"),
        "impact_type": modifier.get::<String, _>("impact_type"),
        "sort_order": modifier.get::<i32, _>("sort_order"),
        "active": modifier.get::<bool, _>("active"),
        "created_at": modifier.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": modifier.get::<chrono::NaiveDateTime, _>("updated_at")
    }))
    .collect::<Vec<_>>();
    Ok(json!({
        "id": group_id,
        "product_type_id": row.get::<Option<i64>, _>("product_type_id"),
        "name": row.get::<String, _>("name"),
        "allows_multiple": row.get::<bool, _>("allows_multiple"),
        "sort_order": row.get::<i32, _>("sort_order"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at"),
        "modifiers": modifiers
    }))
}

fn category_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "name": row.get::<String, _>("name"),
        "slug": row.get::<String, _>("slug"),
        "bolivia_only": row.get::<bool, _>("bolivia_only"),
        "sort_order": row.get::<i32, _>("sort_order"),
        "active": row.get::<bool, _>("active"),
        "product_types_count": row.try_get::<i64, _>("product_types_count").ok(),
        "created_at": row.try_get::<chrono::NaiveDateTime, _>("created_at").ok(),
        "updated_at": row.try_get::<chrono::NaiveDateTime, _>("updated_at").ok()
    })
}

fn product_type_value(row: sqlx::postgres::PgRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "service_category_id": row.get::<i64, _>("service_category_id"),
        "name": row.get::<String, _>("name"),
        "slug": row.get::<String, _>("slug"),
        "base_price_usd": quotes::decimal_number(row.get::<Decimal, _>("base_price_usd")),
        "base_days_min": row.get::<i32, _>("base_days_min"),
        "base_days_max": row.get::<i32, _>("base_days_max"),
        "is_floor_not_ceiling": row.get::<bool, _>("is_floor_not_ceiling"),
        "sort_order": row.get::<i32, _>("sort_order"),
        "active": row.get::<bool, _>("active"),
        "created_at": row.try_get::<chrono::NaiveDateTime, _>("created_at").ok(),
        "updated_at": row.try_get::<chrono::NaiveDateTime, _>("updated_at").ok(),
        "category": {"id": row.get::<i64, _>("service_category_id"), "name": row.get::<String, _>("category_name")}
    })
}

fn modifier_value(row: sqlx::postgres::PgRow) -> Value {
    let group = row
        .try_get::<Option<String>, _>("group_name")
        .ok()
        .flatten()
        .map(|name| {
            json!({
                "id": row.get::<i64, _>("modifier_group_id"),
                "product_type_id": row.try_get::<Option<i64>, _>("product_type_id").ok().flatten(),
                "name": name,
                "allows_multiple": row.try_get::<Option<bool>, _>("allows_multiple").ok().flatten()
            })
        });
    json!({
        "id": row.get::<i64, _>("id"),
        "modifier_group_id": row.get::<i64, _>("modifier_group_id"),
        "name": row.get::<String, _>("name"),
        "price_impact_usd": quotes::decimal_number(row.get::<Decimal, _>("price_impact_usd")),
        "time_impact_days": row.get::<i32, _>("time_impact_days"),
        "impact_type": row.get::<String, _>("impact_type"),
        "sort_order": row.get::<i32, _>("sort_order"),
        "active": row.get::<bool, _>("active"),
        "created_at": row.try_get::<chrono::NaiveDateTime, _>("created_at").ok(),
        "updated_at": row.try_get::<chrono::NaiveDateTime, _>("updated_at").ok(),
        "modifier_group": group
    })
}

fn validate_name_slug(name: &str, slug: &str, sort_order: i32) -> Result<(), ApiError> {
    if name.trim().is_empty()
        || name.chars().count() > 255
        || slug.trim().is_empty()
        || slug.chars().count() > 255
        || sort_order < 0
    {
        return Err(ApiError::BadRequest(
            "The name, slug, or sort order is invalid.".into(),
        ));
    }
    Ok(())
}

fn validate_partial_name_slug(
    name: Option<&str>,
    slug: Option<&str>,
    sort_order: Option<i32>,
) -> Result<(), ApiError> {
    if name.is_some_and(|value| value.trim().is_empty() || value.chars().count() > 255)
        || slug.is_some_and(|value| value.trim().is_empty() || value.chars().count() > 255)
        || sort_order.is_some_and(|value| value < 0)
    {
        return Err(ApiError::BadRequest(
            "The name, slug, or sort order is invalid.".into(),
        ));
    }
    Ok(())
}

fn validate_quote_values(price: Decimal, days_min: i32, days_max: i32) -> Result<(), ApiError> {
    if price < Decimal::ZERO || days_min < 1 || days_max < days_min {
        return Err(ApiError::BadRequest(
            "The price and schedule range are invalid.".into(),
        ));
    }
    Ok(())
}

fn validate_impact(impact: &str) -> Result<(), ApiError> {
    if !matches!(impact, "additive" | "multiplier") {
        return Err(ApiError::BadRequest(
            "impact_type must be additive or multiplier.".into(),
        ));
    }
    Ok(())
}

fn parse_decimal(value: &Value) -> Result<Decimal, ApiError> {
    let value = match value {
        Value::Number(number) => number.to_string(),
        Value::String(text) => text.clone(),
        _ => return Err(ApiError::BadRequest("The price must be numeric.".into())),
    };
    Decimal::from_str_exact(&value)
        .map_err(|_| ApiError::BadRequest("The price must be numeric.".into()))
}

async fn add_price_history(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    modifier_id: i64,
    admin_id: i64,
    old_value: Decimal,
    new_value: Decimal,
    reason: Option<&str>,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO price_change_history (changeable_type, changeable_id, old_value, new_value, reason, admin_id) \
         VALUES ('App\\Models\\Modifier', $1, $2, $3, $4, $5)",
    )
    .bind(modifier_id)
    .bind(old_value)
    .bind(new_value)
    .bind(reason)
    .bind(admin_id)
    .execute(&mut **tx)
    .await?;
    Ok(())
}
