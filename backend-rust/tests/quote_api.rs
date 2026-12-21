use axum::{body::Body, http::Request};
use portfolio_saas::{AppState, build_router};
use redis::Client as RedisClient;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt;

async fn response_json(
    router: &axum::Router,
    request: Request<Body>,
) -> (axum::http::StatusCode, Value) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    (status, serde_json::from_slice(&body).unwrap())
}

async fn seed(pool: &PgPool) -> (i64, i64, i64, i64) {
    sqlx::query("TRUNCATE quote_modifiers, quotes, modifiers, modifier_groups, product_types, service_categories, users, settings RESTART IDENTITY CASCADE")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO users (name, email, password) VALUES ('Legacy User', 'legacy@example.test', 'old-hash')")
        .execute(pool)
        .await
        .unwrap();
    let category_id: i64 = sqlx::query_scalar(
        "INSERT INTO service_categories (name, slug, sort_order, active) \
         VALUES ('Web', 'web', 1, TRUE) RETURNING id",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO service_categories (name, slug, sort_order, active) \
         VALUES ('Hidden', 'hidden', 2, FALSE)",
    )
    .execute(pool)
    .await
    .unwrap();
    let product_id: i64 = sqlx::query_scalar(
        "INSERT INTO product_types (service_category_id, name, slug, base_price_usd, \
         base_days_min, base_days_max, sort_order, active) \
         VALUES ($1, 'Landing page', 'landing-page', 350, 5, 5, 1, TRUE) RETURNING id",
    )
    .bind(category_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO product_types (service_category_id, name, slug, base_price_usd, \
         base_days_min, base_days_max, sort_order, active) \
         VALUES ($1, 'Retired page', 'retired-page', 100, 2, 2, 2, FALSE)",
    )
    .bind(category_id)
    .execute(pool)
    .await
    .unwrap();
    let multi_group_id: i64 = sqlx::query_scalar(
        "INSERT INTO modifier_groups (product_type_id, name, allows_multiple, sort_order) \
         VALUES ($1, 'Extras', TRUE, 1) RETURNING id",
    )
    .bind(product_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let single_group_id: i64 = sqlx::query_scalar(
        "INSERT INTO modifier_groups (product_type_id, name, allows_multiple, sort_order) \
         VALUES ($1, 'UX level', FALSE, 2) RETURNING id",
    )
    .bind(product_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let full_stack_id: i64 = sqlx::query_scalar(
        "INSERT INTO modifiers (modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, sort_order, active) \
         VALUES ($1, 'Full stack', 500, 5, 'additive', 1, TRUE) RETURNING id",
    )
    .bind(multi_group_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let ux_basic_id: i64 = sqlx::query_scalar(
        "INSERT INTO modifiers (modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, sort_order, active) \
         VALUES ($1, 'Basic UX', 0, 0, 'additive', 1, TRUE) RETURNING id",
    )
    .bind(single_group_id)
    .fetch_one(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO modifiers (modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, sort_order, active) \
         VALUES ($1, 'Advanced UX', 100, 2, 'additive', 2, TRUE)",
    )
    .bind(single_group_id)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO modifiers (modifier_group_id, name, price_impact_usd, time_impact_days, impact_type, sort_order, active) \
         VALUES ($1, 'Retired extra', 999, 99, 'additive', 3, FALSE)",
    )
    .bind(multi_group_id)
    .execute(pool)
    .await
    .unwrap();
    (category_id, product_id, full_stack_id, ux_basic_id)
}

#[tokio::test]
#[ignore = "requires dedicated TEST_DATABASE_URL and TEST_REDIS_URL services"]
async fn quote_api_and_legacy_schema_migration_work_against_postgres_and_redis() {
    let database_url = std::env::var("TEST_DATABASE_URL")
        .expect("TEST_DATABASE_URL must point to a disposable database");
    let redis_url = std::env::var("TEST_REDIS_URL")
        .expect("TEST_REDIS_URL must point to a disposable Redis instance");
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(&database_url)
        .await
        .unwrap();

    // Mimic Laravel's original users table and data to verify migration parity.
    sqlx::query(
        "CREATE TABLE users (id BIGSERIAL PRIMARY KEY, name VARCHAR(255) NOT NULL, \
         email VARCHAR(255) NOT NULL UNIQUE, email_verified_at TIMESTAMP, \
         password VARCHAR(255) NOT NULL, remember_token VARCHAR(100), \
         created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO users (name, email, password) VALUES ('Legacy User', 'legacy@example.test', 'old-hash')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::migrate!("./migrations").run(&pool).await.unwrap();
    sqlx::raw_sql(include_str!(
        "../migrations/20260801000000_core_quote_schema.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let existing_user: (String, String, Option<String>) = sqlx::query_as(
        "SELECT name, email, password FROM users WHERE email = 'legacy@example.test'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        existing_user,
        (
            "Legacy User".into(),
            "legacy@example.test".into(),
            Some("old-hash".into())
        )
    );
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT is_nullable = 'YES' FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'users' AND column_name = 'password'",
    )
    .fetch_one(&pool)
    .await
    .unwrap());

    let (category_id, product_id, full_stack_id, ux_basic_id) = seed(&pool).await;
    let redis = RedisClient::open(redis_url)
        .unwrap()
        .get_connection_manager()
        .await
        .unwrap();
    let state = AppState::new(pool.clone(), "http://localhost:3000")
        .unwrap()
        .with_rate_limiter(redis);
    let router = build_router(state);

    let (status, categories) = response_json(
        &router,
        Request::get("/api/v1/quotes/categories")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(categories["data"].as_array().unwrap().len(), 1);
    assert_eq!(categories["data"][0]["product_types_count"], 1);

    let (status, products) = response_json(
        &router,
        Request::get(format!(
            "/api/v1/quotes/product-types?category_id={category_id}"
        ))
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(products["data"].as_array().unwrap().len(), 1);
    assert_eq!(products["data"][0]["category"]["slug"], "web");

    let (status, groups) = response_json(
        &router,
        Request::get(format!(
            "/api/v1/quotes/modifiers?product_type_id={product_id}"
        ))
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(groups["data"].as_array().unwrap().len(), 2);
    assert_eq!(groups["data"][0]["modifiers"].as_array().unwrap().len(), 1);
    let (status, missing_product_id) = response_json(
        &router,
        Request::get("/api/v1/quotes/modifiers")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(missing_product_id["errors"].is_array());

    let (status, estimate) = response_json(
        &router,
        Request::post("/api/v1/quotes/calculate")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "192.0.2.50")
            .header("cookie", "portfolio_session=quote-e2e")
            .body(Body::from(
                json!({"product_type_id": product_id, "modifier_ids": [full_stack_id]}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(estimate["data"]["estimated_price_min"], 850.0);
    assert_eq!(estimate["data"]["estimated_price_max"], 977.5);
    assert_eq!(estimate["data"]["estimated_days_min"], 10);

    let (status, selected_twice_from_single_group) = response_json(
        &router,
        Request::post("/api/v1/quotes/calculate")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "192.0.2.51")
            .body(Body::from(
                json!({"product_type_id": product_id, "modifier_ids": [ux_basic_id, ux_basic_id + 1]})
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        selected_twice_from_single_group["errors"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (status, date) = response_json(
        &router,
        Request::get("/api/v1/quotes/next-available-start-date")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        date["data"]["next_available_start_date"],
        "As soon as possible — typically within 2 weeks"
    );

    for index in 0..30 {
        let (status, _) = response_json(
            &router,
            Request::post("/api/v1/quotes/calculate")
                .header("content-type", "application/json")
                .header("x-forwarded-for", "192.0.2.52")
                .header("cookie", "portfolio_session=rate-limit")
                .body(Body::from(
                    json!({"product_type_id": product_id}).to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "request {index}");
    }
    let (status, limited) = response_json(
        &router,
        Request::post("/api/v1/quotes/calculate")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "192.0.2.52")
            .header("cookie", "portfolio_session=rate-limit")
            .body(Body::from(
                json!({"product_type_id": product_id}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(limited["errors"].as_array().unwrap().len(), 1);

    drop(router);
    pool.close().await;
}
