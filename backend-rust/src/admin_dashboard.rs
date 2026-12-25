use axum::{Json, extract::State, http::HeaderMap};
use rust_decimal::Decimal;
use serde_json::{Map, Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth, jobs, quotes};

pub(crate) async fn metrics(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let payload = sqlx::query_scalar::<_, Value>(
        "SELECT payload FROM admin_dashboard_metric_snapshots WHERE snapshot_key = 'latest'",
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::Unavailable(
        "dashboard metrics are being prepared",
    ))?;
    Ok(Json(json!({"data": payload})))
}

pub async fn refresh_dashboard_metrics(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    let statuses = sqlx::query(
        "SELECT status, COUNT(*)::BIGINT AS total FROM projects WHERE is_test = FALSE GROUP BY status",
    )
    .fetch_all(pool)
    .await?;
    let mut projects_by_status = Map::with_capacity(statuses.len());
    for row in statuses {
        projects_by_status.insert(
            row.get::<String, _>("status"),
            json!(row.get::<i64, _>("total")),
        );
    }
    let revenue: Decimal = sqlx::query_scalar(
        "SELECT COALESCE(SUM(amount_usd), 0)::NUMERIC(10,2) FROM payments \
         WHERE is_test = FALSE AND status = 'confirmed'",
    )
    .fetch_one(pool)
    .await?;
    let pending_contracts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM contracts WHERE is_test = FALSE AND status IN ('draft', 'approved_pending_send')",
    )
    .fetch_one(pool)
    .await?;
    let new_leads_this_month: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM quotes WHERE is_test = FALSE AND status = 'sent_as_lead' \
         AND created_at >= date_trunc('month', now()) \
         AND created_at < date_trunc('month', now()) + INTERVAL '1 month'",
    )
    .fetch_one(pool)
    .await?;
    let average_delivery_days: Option<Decimal> = sqlx::query_scalar(
        "SELECT ROUND(AVG(ABS(actual_delivery_date - actual_start_date))::NUMERIC, 1) \
         FROM projects WHERE is_test = FALSE AND status = 'delivered' \
         AND actual_start_date IS NOT NULL AND actual_delivery_date IS NOT NULL",
    )
    .fetch_one(pool)
    .await?;
    let payload = json!({
        "projects_by_status": Value::Object(projects_by_status),
        "total_revenue": quotes::decimal_number(revenue),
        "pending_contracts": pending_contracts,
        "new_leads_this_month": new_leads_this_month,
        "average_delivery_days": average_delivery_days.map(quotes::decimal_number)
    });
    sqlx::query(
        "INSERT INTO admin_dashboard_metric_snapshots (snapshot_key, payload, generated_at) \
         VALUES ('latest', $1, now()) ON CONFLICT (snapshot_key) DO UPDATE SET \
         payload = EXCLUDED.payload, generated_at = EXCLUDED.generated_at",
    )
    .bind(payload)
    .execute(pool)
    .await?;
    Ok(())
}

pub(crate) async fn recalibration(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let rows = sqlx::query(
        "SELECT p.id AS project_id, p.confirmed_delivery_date, p.actual_delivery_date, \
         c.quote_snapshot FROM projects p JOIN LATERAL ( \
         SELECT quote_snapshot FROM contracts c WHERE c.project_id = p.id \
         AND c.status = 'signed' AND c.is_test = FALSE \
         ORDER BY c.signed_at DESC NULLS LAST, c.id DESC LIMIT 1 \
         ) c ON TRUE WHERE p.is_test = FALSE AND p.status = 'delivered' \
         AND p.scope_changed = FALSE AND p.confirmed_delivery_date IS NOT NULL \
         AND p.actual_delivery_date IS NOT NULL",
    )
    .fetch_all(&state.db)
    .await?;
    let mut data = rows
        .into_iter()
        .map(|row| {
            let confirmed: chrono::NaiveDate = row.get("confirmed_delivery_date");
            let actual: chrono::NaiveDate = row.get("actual_delivery_date");
            let snapshot: Value = row.get("quote_snapshot");
            let quoted_price = snapshot["price_usd"]
                .as_f64()
                .or_else(|| snapshot["price_usd"].as_str()?.parse().ok())
                .unwrap_or(0.0);
            json!({
                "project_id": row.get::<i64, _>("project_id"),
                "product_type_name": snapshot["product_type_name"].as_str().unwrap_or("Unknown"),
                "quoted_price": quoted_price,
                "confirmed_delivery_date": confirmed.format("%Y-%m-%d").to_string(),
                "actual_delivery_date": actual.format("%Y-%m-%d").to_string(),
                "deviation_days": (actual - confirmed).num_days()
            })
        })
        .collect::<Vec<_>>();
    data.sort_by(|left, right| {
        right["deviation_days"]
            .as_i64()
            .unwrap_or_default()
            .unsigned_abs()
            .cmp(
                &left["deviation_days"]
                    .as_i64()
                    .unwrap_or_default()
                    .unsigned_abs(),
            )
    });
    Ok(Json(json!({"data": data})))
}

pub(crate) async fn deleted_users(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _admin = auth::require_admin_2fa(&state, &headers).await?;
    let retention_days = jobs::account_retention_days(&state.db).await?;
    let rows = sqlx::query(
        "SELECT id, name, email, deleted_at, exit_survey_reason, created_at FROM users \
         WHERE deleted_at IS NOT NULL AND anonymized_at IS NULL \
         AND deleted_at >= now() - ($1::BIGINT * INTERVAL '1 day') \
         ORDER BY deleted_at DESC, id DESC",
    )
    .bind(retention_days)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| {
        json!({
            "id": row.get::<i64, _>("id"),
            "name": row.get::<String, _>("name"),
            "email": row.get::<String, _>("email"),
            "deleted_at": row.get::<chrono::NaiveDateTime, _>("deleted_at"),
            "exit_survey_reason": row.get::<Option<String>, _>("exit_survey_reason"),
            "created_at": row.get::<chrono::NaiveDateTime, _>("created_at")
        })
    })
    .collect::<Vec<_>>();
    Ok(Json(json!({"data": rows})))
}
