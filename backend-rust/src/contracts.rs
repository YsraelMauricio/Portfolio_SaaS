use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::HeaderMap,
};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row;

use crate::{ApiError, AppState, auth};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CreateContractRequest {
    project_id: i64,
    quote_snapshot_override: Option<QuoteSnapshotOverride>,
    is_test: Option<bool>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct QuoteSnapshotOverride {
    product_type_name: String,
    price_usd: Decimal,
    estimated_days_min: i32,
    estimated_days_max: i32,
    #[serde(default)]
    modifiers: Vec<String>,
    #[serde(default)]
    technologies: Vec<String>,
}

impl QuoteSnapshotOverride {
    fn validate(&self) -> Result<(), ApiError> {
        if self.product_type_name.trim().is_empty()
            || self.product_type_name.chars().count() > 255
            || self.price_usd < Decimal::ZERO
            || self.estimated_days_min < 1
            || self.estimated_days_max < self.estimated_days_min
            || self.estimated_days_max > 36_500
            || self.modifiers.len() > 100
            || self.technologies.len() > 100
            || self
                .modifiers
                .iter()
                .chain(self.technologies.iter())
                .any(|value| value.trim().is_empty() || value.chars().count() > 255)
        {
            return Err(ApiError::BadRequest(
                "The quote snapshot override is invalid.".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    request: Result<Json<CreateContractRequest>, JsonRejection>,
) -> Result<(axum::http::StatusCode, Json<Value>), ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let Json(request) =
        request.map_err(|_| ApiError::BadRequest("The contract request is invalid.".into()))?;
    if request.project_id < 1 {
        return Err(ApiError::BadRequest("project_id must be positive.".into()));
    }
    let project = sqlx::query("SELECT id, quote_id, user_id, is_test FROM projects WHERE id = $1")
        .bind(request.project_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::NotFound("Project not found.".into()))?;
    let project_id: i64 = project.get("id");
    let project_quote_id: Option<i64> = project.get("quote_id");
    let project_user_id: i64 = project.get("user_id");
    let project_is_test: bool = project.get("is_test");

    let snapshot = if let Some(override_snapshot) = request.quote_snapshot_override {
        override_snapshot.validate()?;
        json!({
            "product_type_name": override_snapshot.product_type_name,
            "price_usd": override_snapshot.price_usd.to_f64().ok_or(ApiError::Internal)?,
            "estimated_days_min": override_snapshot.estimated_days_min,
            "estimated_days_max": override_snapshot.estimated_days_max,
            "modifiers": override_snapshot.modifiers,
            "technologies": override_snapshot.technologies
        })
    } else if let Some(quote_id) = project_quote_id {
        build_snapshot_from_quote(&state, quote_id).await?
    } else {
        return Err(ApiError::BadRequest(
            "This project has no associated quote. Provide a quote_snapshot_override to create a contract."
                .into(),
        ));
    };
    let mut tx = state.db.begin().await?;
    let contract = sqlx::query(
        "INSERT INTO contracts (project_id, quote_snapshot, status, generated_at, is_test) \
         VALUES ($1, $2, 'draft', now(), $3) RETURNING id, project_id, quote_snapshot, status, \
         documenso_document_id, generated_at, approved_by_admin_at, sent_at, signed_at, \
         cancelled_at, pdf_media_id, is_test, created_at, updated_at",
    )
    .bind(project_id)
    .bind(snapshot)
    .bind(request.is_test.unwrap_or(project_is_test))
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        axum::http::StatusCode::CREATED,
        Json(json!({"data": contract_json(contract, Some(project_user_id))})),
    ))
}

async fn build_snapshot_from_quote(state: &AppState, quote_id: i64) -> Result<Value, ApiError> {
    let quote = sqlx::query(
        "SELECT q.estimated_price_max, q.estimated_price_min, q.estimated_days_min, \
         q.estimated_days_max, q.quote_snapshot, pt.name AS product_type_name FROM quotes q \
         LEFT JOIN product_types pt ON pt.id = q.product_type_id WHERE q.id = $1",
    )
    .bind(quote_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("The project's quote was not found.".into()))?;
    let saved_snapshot: Option<Value> = quote.try_get("quote_snapshot")?;
    if let Some(snapshot) = saved_snapshot
        && snapshot
            .get("product_type_name")
            .and_then(Value::as_str)
            .is_some()
        && snapshot.get("price_usd").and_then(Value::as_f64).is_some()
        && snapshot
            .get("estimated_days_min")
            .and_then(Value::as_i64)
            .is_some()
        && snapshot
            .get("estimated_days_max")
            .and_then(Value::as_i64)
            .is_some()
        && snapshot
            .get("modifiers")
            .and_then(Value::as_array)
            .is_some()
        && snapshot
            .get("technologies")
            .and_then(Value::as_array)
            .is_some()
    {
        return Ok(snapshot);
    }
    let modifiers = sqlx::query_scalar::<_, String>(
        "SELECT m.name FROM quote_modifiers qm JOIN modifiers m ON m.id = qm.modifier_id \
         WHERE qm.quote_id = $1 ORDER BY m.sort_order, m.id",
    )
    .bind(quote_id)
    .fetch_all(&state.db)
    .await?;
    let price: Decimal = quote
        .try_get::<Option<Decimal>, _>("estimated_price_max")?
        .or(quote.try_get::<Option<Decimal>, _>("estimated_price_min")?)
        .unwrap_or(Decimal::ZERO);
    let price_number = price.to_f64().ok_or(ApiError::Internal)?;
    Ok(json!({
        "product_type_name": quote.try_get::<Option<String>, _>("product_type_name")?
            .unwrap_or_else(|| "Unknown Product Type".into()),
        "price_usd": price_number,
        "estimated_days_min": quote.try_get::<Option<i32>, _>("estimated_days_min")?.unwrap_or_default(),
        "estimated_days_max": quote.try_get::<Option<i32>, _>("estimated_days_max")?.unwrap_or_default(),
        "modifiers": modifiers,
        "technologies": []
    }))
}

pub(crate) async fn cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(contract_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let mut tx = state.db.begin().await?;
    let contract = sqlx::query("SELECT id, status FROM contracts WHERE id = $1 FOR UPDATE")
        .bind(contract_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::NotFound("Contract not found.".into()))?;
    let status: String = contract.get("status");
    if !matches!(status.as_str(), "draft" | "approved_pending_send" | "sent") {
        return Err(ApiError::BadRequest(format!(
            "Contract cannot be cancelled from status \"{status}\". Cancellation is only allowed from: draft, approved_pending_send, sent."
        )));
    }
    let row = sqlx::query(
        "UPDATE contracts SET status = 'cancelled', cancelled_at = now(), updated_at = now() \
         WHERE id = $1 RETURNING id, project_id, quote_snapshot, status, documenso_document_id, \
         generated_at, approved_by_admin_at, sent_at, signed_at, cancelled_at, pdf_media_id, \
         is_test, created_at, updated_at",
    )
    .bind(contract_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"data": contract_json(row, None)})))
}

pub(crate) async fn approve_send(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(contract_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let admin = auth::require_admin_2fa(&state, &headers).await?;
    auth::verify_admin_csrf(&headers, &admin)?;
    let mut tx = state.db.begin().await?;
    let contract = sqlx::query("SELECT id, status FROM contracts WHERE id = $1 FOR UPDATE")
        .bind(contract_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| ApiError::NotFound("Contract not found.".into()))?;
    let status: String = contract.get("status");
    if status != "draft" {
        return Err(ApiError::BadRequest(format!(
            "Contract must be in \"draft\" status to approve and send. Current status: {status}"
        )));
    }
    let sent_at = chrono::Utc::now().naive_utc();
    let document_id = format!(
        "DOCUMENSO_MOCK_{contract_id}_{}",
        chrono::Utc::now().timestamp()
    );
    let row = sqlx::query(
        "UPDATE contracts SET status = 'sent', documenso_document_id = $1, \
         approved_by_admin_at = $2, sent_at = $2, updated_at = $2 WHERE id = $3 \
         RETURNING id, project_id, quote_snapshot, status, documenso_document_id, \
         generated_at, approved_by_admin_at, sent_at, signed_at, cancelled_at, pdf_media_id, \
         is_test, created_at, updated_at",
    )
    .bind(&document_id)
    .bind(sent_at)
    .bind(contract_id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        contract_id,
        admin_id = admin.user_id,
        "Contract approved and recorded with the development Documenso mock"
    );
    Ok(Json(json!({"data": contract_json(row, None)})))
}

pub(crate) async fn show(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(contract_id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    let session = auth::authenticated_session(&state, &headers).await?;
    let contract = sqlx::query(
        "SELECT c.id, c.project_id, c.quote_snapshot, c.status, c.documenso_document_id, \
         c.generated_at, c.approved_by_admin_at, c.sent_at, c.signed_at, c.cancelled_at, \
         c.pdf_media_id, c.is_test, c.created_at, c.updated_at, p.user_id \
         FROM contracts c JOIN projects p ON p.id = c.project_id WHERE c.id = $1",
    )
    .bind(contract_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::NotFound("Contract not found.".into()))?;
    let owner_id: i64 = contract.get("user_id");
    let admin_role: bool = if owner_id == session.user_id {
        false
    } else {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM model_has_roles mr JOIN roles r ON r.id = mr.role_id \
             WHERE mr.model_id = $1 AND mr.model_type = 'App\\Models\\User' \
             AND r.name = 'admin' AND r.guard_name = 'web')",
        )
        .bind(session.user_id)
        .fetch_one(&state.db)
        .await?
    };
    if owner_id != session.user_id && !admin_role {
        return Err(ApiError::NotFound("Contract not found.".into()));
    }
    if admin_role {
        auth::require_admin_2fa(&state, &headers).await?;
    }
    Ok(Json(json!({"data": contract_json(contract, None)})))
}

fn contract_json(row: sqlx::postgres::PgRow, project_user_id: Option<i64>) -> Value {
    let mut data = json!({
        "id": row.get::<i64, _>("id"),
        "project_id": row.get::<i64, _>("project_id"),
        "quote_snapshot": row.get::<Value, _>("quote_snapshot"),
        "status": row.get::<String, _>("status"),
        "documenso_document_id": row.get::<Option<String>, _>("documenso_document_id"),
        "generated_at": row.get::<Option<chrono::NaiveDateTime>, _>("generated_at"),
        "approved_by_admin_at": row.get::<Option<chrono::NaiveDateTime>, _>("approved_by_admin_at"),
        "sent_at": row.get::<Option<chrono::NaiveDateTime>, _>("sent_at"),
        "signed_at": row.get::<Option<chrono::NaiveDateTime>, _>("signed_at"),
        "cancelled_at": row.get::<Option<chrono::NaiveDateTime>, _>("cancelled_at"),
        "pdf_media_id": row.get::<Option<i64>, _>("pdf_media_id"),
        "is_test": row.get::<bool, _>("is_test"),
        "created_at": row.get::<chrono::NaiveDateTime, _>("created_at"),
        "updated_at": row.get::<chrono::NaiveDateTime, _>("updated_at")
    });
    if let Some(user_id) = project_user_id {
        data["project"] = json!({"id": data["project_id"], "user_id": user_id});
    }
    data
}
