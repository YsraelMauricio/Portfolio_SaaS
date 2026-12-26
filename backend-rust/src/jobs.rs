use sqlx::PgPool;

const ANONYMIZATION_BATCH_SIZE: i64 = 250;

pub(crate) async fn account_retention_days(pool: &PgPool) -> Result<i64, sqlx::Error> {
    let configured_days: Option<String> =
        sqlx::query_scalar("SELECT value FROM settings WHERE key = 'account_retention_days'")
            .fetch_optional(pool)
            .await?;
    Ok(configured_days
        .and_then(|value| value.parse::<i64>().ok())
        .unwrap_or(60)
        .max(0))
}

/// Anonymizes deleted accounts after the configured retention window.
///
/// Relational rows are kept intact: only identity and account recovery data are
/// scrubbed, so quotes, projects, contracts, and payments retain their owner ID.
pub async fn anonymize_expired_accounts(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let retention_days = account_retention_days(pool).await?;

    let mut total = 0_u64;
    loop {
        let mut transaction = pool.begin().await?;
        let anonymized_ids: Vec<i64> = sqlx::query_scalar(
            "WITH candidates AS (\
                SELECT id FROM users \
                WHERE deleted_at IS NOT NULL AND anonymized_at IS NULL \
                  AND deleted_at < now() - ($1::BIGINT * INTERVAL '1 day') \
                ORDER BY deleted_at, id \
                LIMIT $2 FOR UPDATE SKIP LOCKED\
             ) \
             UPDATE users AS user_row SET \
                name = 'Deleted User #' || user_row.id::TEXT, \
                email = 'deleted-' || user_row.id::TEXT || '@anonymous', \
                password = NULL, remember_token = NULL, two_factor_secret = NULL, \
                two_factor_enabled = FALSE, exit_survey_reason = NULL, anonymized_at = now() \
             FROM candidates WHERE user_row.id = candidates.id \
             RETURNING user_row.id",
        )
        .bind(retention_days)
        .bind(ANONYMIZATION_BATCH_SIZE)
        .fetch_all(&mut *transaction)
        .await?;

        if anonymized_ids.is_empty() {
            transaction.rollback().await?;
            break;
        }
        sqlx::query("DELETE FROM browser_sessions WHERE user_id = ANY($1)")
            .bind(&anonymized_ids)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        total += anonymized_ids.len() as u64;
    }
    Ok(total)
}
