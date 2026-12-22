use std::collections::{HashMap, HashSet};

use axum::{
    Json,
    extract::{Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use redis::Script;
use rust_decimal::{Decimal, RoundingStrategy, prelude::ToPrimitive};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{FromRow, Row};

use crate::{ApiError, AppState};

const CALCULATE_LIMIT: i64 = 30;
const CALCULATE_WINDOW_SECONDS: i64 = 60;
const NEXT_START_DATE_DEFAULT: &str = "As soon as possible — typically within 2 weeks";

#[derive(Debug, Serialize)]
struct Category {
    id: i64,
    name: String,
    slug: String,
    bolivia_only: bool,
    sort_order: i32,
    active: bool,
    product_types_count: i64,
}

pub(crate) async fn categories(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let rows = sqlx::query(
        "SELECT c.id, c.name, c.slug, c.bolivia_only, c.sort_order, c.active, \
         COUNT(pt.id) FILTER (WHERE pt.active) AS product_types_count \
         FROM service_categories c LEFT JOIN product_types pt ON pt.service_category_id = c.id \
         WHERE c.active = TRUE GROUP BY c.id ORDER BY c.sort_order, c.id",
    )
    .fetch_all(&state.db)
    .await?;

    let data = rows
        .into_iter()
        .map(|row| Category {
            id: row.get("id"),
            name: row.get("name"),
            slug: row.get("slug"),
            bolivia_only: row.get("bolivia_only"),
            sort_order: row.get("sort_order"),
            active: row.get("active"),
            product_types_count: row.get("product_types_count"),
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"data": data})))
}

#[derive(Debug, Deserialize)]
pub(crate) struct ProductTypeFilter {
    category_id: Option<i64>,
}

pub(crate) async fn product_types(
    State(state): State<AppState>,
    filter: Result<Query<ProductTypeFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The query parameters are invalid.".to_owned()))?;
    let rows = sqlx::query(
        "SELECT pt.id, pt.service_category_id, pt.name, pt.slug, pt.base_price_usd, \
         pt.base_days_min, pt.base_days_max, pt.is_floor_not_ceiling, pt.sort_order, pt.active, \
         c.id AS category_id, c.name AS category_name, c.slug AS category_slug \
         FROM product_types pt JOIN service_categories c ON c.id = pt.service_category_id \
         WHERE pt.active = TRUE AND c.active = TRUE \
         AND ($1::BIGINT IS NULL OR pt.service_category_id = $1) \
         ORDER BY pt.sort_order, pt.id",
    )
    .bind(filter.category_id)
    .fetch_all(&state.db)
    .await?;

    let data = rows
        .into_iter()
        .map(|row| {
            json!({
                "id": row.get::<i64, _>("id"),
                "service_category_id": row.get::<i64, _>("service_category_id"),
                "name": row.get::<String, _>("name"),
                "slug": row.get::<String, _>("slug"),
                "base_price_usd": decimal_number(row.get::<Decimal, _>("base_price_usd")),
                "base_days_min": row.get::<i32, _>("base_days_min"),
                "base_days_max": row.get::<i32, _>("base_days_max"),
                "is_floor_not_ceiling": row.get::<bool, _>("is_floor_not_ceiling"),
                "sort_order": row.get::<i32, _>("sort_order"),
                "active": row.get::<bool, _>("active"),
                "category": {
                    "id": row.get::<i64, _>("category_id"),
                    "name": row.get::<String, _>("category_name"),
                    "slug": row.get::<String, _>("category_slug"),
                }
            })
        })
        .collect::<Vec<_>>();
    Ok(Json(json!({"data": data})))
}

#[derive(Debug, Deserialize)]
pub(crate) struct ModifierFilter {
    product_type_id: Option<i64>,
}

#[derive(Debug, FromRow)]
struct ModifierGroupRow {
    id: i64,
    product_type_id: Option<i64>,
    name: String,
    allows_multiple: bool,
    sort_order: i32,
    modifier_id: Option<i64>,
    modifier_name: Option<String>,
    price_impact_usd: Option<Decimal>,
    time_impact_days: Option<i32>,
    impact_type: Option<String>,
    modifier_sort_order: Option<i32>,
}

pub(crate) async fn modifiers(
    State(state): State<AppState>,
    filter: Result<Query<ModifierFilter>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let Query(filter) =
        filter.map_err(|_| ApiError::BadRequest("The query parameters are invalid.".to_owned()))?;
    let product_type_id = filter
        .product_type_id
        .ok_or_else(|| ApiError::BadRequest("The product_type_id field is required.".to_owned()))?;
    let product_exists: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM product_types WHERE id = $1)")
            .bind(product_type_id)
            .fetch_one(&state.db)
            .await?;
    if !product_exists {
        return Err(ApiError::BadRequest(
            "The selected product_type_id is invalid.".to_owned(),
        ));
    }

    let rows = sqlx::query_as::<_, ModifierGroupRow>(
        "SELECT g.id, g.product_type_id, g.name, g.allows_multiple, g.sort_order, \
         m.id AS modifier_id, m.name AS modifier_name, m.price_impact_usd, \
         m.time_impact_days, m.impact_type, m.sort_order AS modifier_sort_order \
         FROM modifier_groups g \
         LEFT JOIN modifiers m ON m.modifier_group_id = g.id AND m.active = TRUE \
         WHERE g.product_type_id = $1 OR g.product_type_id IS NULL \
         ORDER BY g.sort_order, g.id, m.sort_order, m.id",
    )
    .bind(product_type_id)
    .fetch_all(&state.db)
    .await?;

    let mut groups: Vec<Value> = Vec::new();
    for row in rows {
        if groups.last().and_then(|group| group["id"].as_i64()) != Some(row.id) {
            groups.push(json!({
                "id": row.id,
                "product_type_id": row.product_type_id,
                "name": row.name,
                "allows_multiple": row.allows_multiple,
                "sort_order": row.sort_order,
                "modifiers": []
            }));
        }
        if let Some(id) = row.modifier_id {
            groups
                .last_mut()
                .expect("a group was just inserted")
                .get_mut("modifiers")
                .and_then(Value::as_array_mut)
                .expect("modifiers is an array")
                .push(json!({
                    "id": id,
                    "name": row.modifier_name,
                    "price_impact_usd": row.price_impact_usd.map(decimal_number),
                    "time_impact_days": row.time_impact_days,
                    "impact_type": row.impact_type,
                    "sort_order": row.modifier_sort_order,
                    "active": true
                }));
        }
    }
    Ok(Json(json!({"data": groups})))
}

#[derive(Debug, Deserialize)]
pub(crate) struct CalculateQuoteRequest {
    product_type_id: i64,
    #[serde(default)]
    modifier_ids: Vec<i64>,
}

#[derive(Debug, FromRow)]
struct ProductQuoteRow {
    base_price_usd: Decimal,
    base_days_min: i32,
    base_days_max: i32,
    is_floor_not_ceiling: bool,
}

#[derive(Debug, FromRow)]
struct QuoteModifierRow {
    modifier_group_id: i64,
    allows_multiple: bool,
    price_impact_usd: Decimal,
    time_impact_days: i32,
    impact_type: String,
}

#[derive(Debug, Clone, PartialEq)]
struct QuoteEstimate {
    estimated_price_min: Decimal,
    estimated_price_max: Decimal,
    estimated_days_min: i32,
    estimated_days_max: i32,
}

pub(crate) async fn calculate(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<CalculateQuoteRequest>, axum::extract::rejection::JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let Json(request) = request.map_err(|_| {
        ApiError::BadRequest("The quote calculation request is invalid.".to_owned())
    })?;
    apply_rate_limit(&state, &headers).await?;
    if request.product_type_id <= 0 {
        return Err(ApiError::BadRequest(
            "The product_type_id field is invalid.".to_owned(),
        ));
    }
    if request.modifier_ids.len() > 64 {
        return Err(ApiError::BadRequest(
            "No more than 64 modifiers may be selected.".to_owned(),
        ));
    }
    let product = sqlx::query_as::<_, ProductQuoteRow>(
        "SELECT pt.base_price_usd, pt.base_days_min, pt.base_days_max, pt.is_floor_not_ceiling \
         FROM product_types pt JOIN service_categories c ON c.id = pt.service_category_id \
         WHERE pt.id = $1 AND pt.active = TRUE AND c.active = TRUE",
    )
    .bind(request.product_type_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest("The selected product_type_id is invalid or inactive.".into())
    })?;

    let mut selected = HashSet::with_capacity(request.modifier_ids.len());
    for id in &request.modifier_ids {
        if !selected.insert(*id) {
            return Err(ApiError::BadRequest(
                "The modifier_ids list contains a duplicate modifier.".to_owned(),
            ));
        }
    }
    let mut modifiers = Vec::new();
    if !request.modifier_ids.is_empty() {
        modifiers = sqlx::query_as::<_, QuoteModifierRow>(
            "SELECT m.id, m.modifier_group_id, g.allows_multiple, m.price_impact_usd, \
             m.time_impact_days, m.impact_type \
             FROM modifiers m JOIN modifier_groups g ON g.id = m.modifier_group_id \
             WHERE m.id = ANY($1) AND m.active = TRUE \
             AND (g.product_type_id = $2 OR g.product_type_id IS NULL) ORDER BY m.id",
        )
        .bind(&request.modifier_ids)
        .bind(request.product_type_id)
        .fetch_all(&state.db)
        .await?;
        if modifiers.len() != request.modifier_ids.len() {
            return Err(ApiError::BadRequest(
                "One or more selected modifiers are invalid, inactive, or incompatible with this product type.".to_owned(),
            ));
        }
    }
    let mut group_counts = HashMap::new();
    for modifier in &modifiers {
        if !modifier.allows_multiple {
            let count = group_counts
                .entry(modifier.modifier_group_id)
                .or_insert(0usize);
            *count += 1;
            if *count > 1 {
                return Err(ApiError::BadRequest(
                    "Only one modifier may be selected from each single-choice group.".to_owned(),
                ));
            }
        }
    }
    let estimate = calculate_estimate(
        product.base_price_usd,
        product.base_days_min,
        product.base_days_max,
        product.is_floor_not_ceiling,
        modifiers
            .iter()
            .map(|modifier| ModifierImpact {
                price: modifier.price_impact_usd,
                days: modifier.time_impact_days,
                kind: modifier.impact_type.as_str(),
            })
            .collect(),
    );
    Ok((
        StatusCode::OK,
        Json(json!({"data": {
            "estimated_price_min": decimal_number(estimate.estimated_price_min),
            "estimated_price_max": decimal_number(estimate.estimated_price_max),
            "estimated_days_min": estimate.estimated_days_min,
            "estimated_days_max": estimate.estimated_days_max
        }})),
    ))
}

async fn apply_rate_limit(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let mut connection = state.redis.clone().ok_or(ApiError::Unavailable(
        "quote rate limiter is not configured",
    ))?;
    let forwarded_for = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(str::trim);
    let ip = forwarded_for
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|value| value.to_str().ok())
        })
        .unwrap_or("unknown-ip");
    let session = headers
        .get(axum::http::header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookies| {
            cookies.split(';').find_map(|cookie| {
                let (name, value) = cookie.trim().split_once('=')?;
                matches!(name, "portfolio_session" | "laravel_session" | "session").then_some(value)
            })
        })
        .unwrap_or("anonymous");
    let mut digest = Sha256::new();
    digest.update(ip.as_bytes());
    digest.update([0]);
    digest.update(session.as_bytes());
    let digest = digest.finalize();
    let digest_hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let key = format!("rate:quotes:calculate:{digest_hex}");
    let count: i64 = Script::new(
        "local count = redis.call('INCR', KEYS[1]); \
         if count == 1 then redis.call('EXPIRE', KEYS[1], ARGV[1]); end; \
         return count",
    )
    .key(key)
    .arg(CALCULATE_WINDOW_SECONDS)
    .invoke_async(&mut connection)
    .await
    .map_err(|_| ApiError::Unavailable("quote rate limiter is unavailable"))?;
    if count > CALCULATE_LIMIT {
        return Err(ApiError::TooManyRequests);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct ModifierImpact<'a> {
    price: Decimal,
    days: i32,
    kind: &'a str,
}

fn calculate_estimate(
    base_price: Decimal,
    base_days_min: i32,
    base_days_max: i32,
    floor_not_ceiling: bool,
    modifiers: Vec<ModifierImpact<'_>>,
) -> QuoteEstimate {
    let mut price = base_price;
    let mut days_min = base_days_min;
    let mut days_max = base_days_max;
    for modifier in modifiers {
        if modifier.kind == "additive" {
            price += modifier.price;
            days_min = days_min.saturating_add(modifier.days);
            days_max = days_max.saturating_add(modifier.days);
        } else if modifier.kind == "multiplier" {
            let price_factor = Decimal::ONE + modifier.price / Decimal::from(100);
            let days_factor = Decimal::ONE + Decimal::from(modifier.days) / Decimal::from(100);
            price *= price_factor;
            days_min = round_days(Decimal::from(days_min) * days_factor);
            days_max = round_days(Decimal::from(days_max) * days_factor);
        }
    }
    days_min = days_min.max(1);
    days_max = days_max.max(1).max(days_min);
    if floor_not_ceiling {
        days_max = days_max.max(days_min);
    }
    price = price
        .max(Decimal::ZERO)
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    let max = (price * Decimal::new(115, 2))
        .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    QuoteEstimate {
        estimated_price_min: price,
        estimated_price_max: max,
        estimated_days_min: days_min,
        estimated_days_max: days_max,
    }
}

fn round_days(value: Decimal) -> i32 {
    value
        .round_dp_with_strategy(0, RoundingStrategy::MidpointAwayFromZero)
        .to_i32()
        .unwrap_or(if value.is_sign_negative() {
            i32::MIN
        } else {
            i32::MAX
        })
}

pub(crate) fn decimal_number(value: Decimal) -> f64 {
    value
        .to_f64()
        .expect("the bounded quote decimal fits in an IEEE-754 number")
}

#[derive(Debug, Serialize)]
struct StartDateResponse {
    next_available_start_date: String,
}

pub(crate) async fn next_available_start_date(
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    let value = sqlx::query_scalar::<_, String>(
        "SELECT value FROM settings WHERE key = 'next_available_start_date'",
    )
    .fetch_optional(&state.db)
    .await?
    .filter(|value| !value.is_empty())
    .unwrap_or_else(|| NEXT_START_DATE_DEFAULT.to_owned());
    Ok(Json(
        json!({"data": StartDateResponse { next_available_start_date: value }}),
    ))
}

#[cfg(test)]
mod tests {
    use super::{ModifierImpact, calculate_estimate};
    use rust_decimal::Decimal;

    fn impact(price: &str, days: i32, kind: &'static str) -> ModifierImpact<'static> {
        ModifierImpact {
            price: Decimal::from_str_exact(price).unwrap(),
            days,
            kind,
        }
    }

    #[test]
    fn additive_modifiers_apply_price_time_and_fifteen_percent_buffer() {
        let result = calculate_estimate(
            Decimal::new(350, 0),
            5,
            5,
            false,
            vec![impact("500", 5, "additive")],
        );
        assert_eq!(result.estimated_price_min, Decimal::new(850, 0));
        assert_eq!(result.estimated_price_max, Decimal::new(97750, 2));
        assert_eq!(
            (result.estimated_days_min, result.estimated_days_max),
            (10, 10)
        );
    }

    #[test]
    fn multipliers_use_percentage_and_php_compatible_half_away_rounding() {
        let result = calculate_estimate(
            Decimal::new(101, 0),
            5,
            7,
            false,
            vec![impact("10", 10, "multiplier")],
        );
        assert_eq!(result.estimated_price_min, Decimal::new(1111, 1));
        assert_eq!(result.estimated_price_max, Decimal::new(12777, 2));
        assert_eq!(
            (result.estimated_days_min, result.estimated_days_max),
            (6, 8)
        );
    }

    #[test]
    fn negative_adjustments_are_clamped_and_days_keep_valid_order() {
        let result = calculate_estimate(
            Decimal::new(10, 0),
            2,
            1,
            true,
            vec![
                impact("-50", -200, "multiplier"),
                impact("-100", -10, "additive"),
            ],
        );
        assert_eq!(result.estimated_price_min, Decimal::ZERO);
        assert_eq!(result.estimated_price_max, Decimal::ZERO);
        assert_eq!(result.estimated_days_min, 1);
        assert!(result.estimated_days_max >= result.estimated_days_min);
    }
}
