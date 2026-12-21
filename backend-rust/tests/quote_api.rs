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
    let (status, body, _) = response_json_and_headers(router, request).await;
    (status, body)
}

async fn response_json_and_headers(
    router: &axum::Router,
    request: Request<Body>,
) -> (axum::http::StatusCode, Value, Vec<String>) {
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let cookies = response
        .headers()
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok().map(str::to_owned))
        .collect();
    let body = http_body_util::BodyExt::collect(response.into_body())
        .await
        .unwrap()
        .to_bytes();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (status, body, cookies)
}

fn response_cookie(cookies: &[String], name: &str) -> String {
    cookies
        .iter()
        .find_map(|cookie| {
            let (cookie_name, value) = cookie.split_once('=')?;
            (cookie_name == name).then(|| value.split(';').next().unwrap_or_default().to_owned())
        })
        .expect("response contains the requested cookie")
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
async fn quote_and_cookie_auth_preserve_legacy_schema_and_limits() {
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
    sqlx::query("CREATE TABLE media (id BIGSERIAL PRIMARY KEY, file_name VARCHAR(255) NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO media (file_name) VALUES ('legacy-avatar.png')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE users (id BIGSERIAL PRIMARY KEY, name VARCHAR(255) NOT NULL, \
         email VARCHAR(255) NOT NULL UNIQUE, email_verified_at TIMESTAMP, \
         password VARCHAR(255) NOT NULL, remember_token VARCHAR(100), avatar_media_id BIGINT, \
         created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO users (name, email, password, avatar_media_id) VALUES ('Legacy User', 'legacy@example.test', 'old-hash', 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE roles (id BIGSERIAL PRIMARY KEY, name VARCHAR(255) NOT NULL, \
         guard_name VARCHAR(255) NOT NULL, created_at TIMESTAMP, updated_at TIMESTAMP, \
         UNIQUE (name, guard_name))",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO roles (name, guard_name) VALUES ('client', 'web')")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TABLE service_categories (id BIGSERIAL PRIMARY KEY, name VARCHAR(255) NOT NULL, \
         slug VARCHAR(255) NOT NULL UNIQUE, bolivia_only BOOLEAN NOT NULL DEFAULT FALSE, \
         sort_order INTEGER NOT NULL, active BOOLEAN NOT NULL DEFAULT TRUE, \
         created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE product_types (id BIGSERIAL PRIMARY KEY, service_category_id BIGINT NOT NULL \
         REFERENCES service_categories(id) ON DELETE CASCADE, name VARCHAR(255) NOT NULL, \
         slug VARCHAR(255) NOT NULL UNIQUE, base_price_usd NUMERIC(10,2) NOT NULL, \
         base_days_min INTEGER NOT NULL, base_days_max INTEGER NOT NULL, \
         is_floor_not_ceiling BOOLEAN NOT NULL DEFAULT FALSE, sort_order INTEGER NOT NULL, \
         active BOOLEAN NOT NULL DEFAULT TRUE, created_at TIMESTAMP NOT NULL DEFAULT now(), \
         updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE quotes (id BIGSERIAL PRIMARY KEY, user_id BIGINT REFERENCES users(id) ON DELETE SET NULL, \
         product_type_id BIGINT NOT NULL REFERENCES product_types(id), estimated_price_min NUMERIC(10,2) NOT NULL, \
         estimated_price_max NUMERIC(10,2) NOT NULL, estimated_days_min INTEGER NOT NULL, \
         estimated_days_max INTEGER NOT NULL, currency VARCHAR(3) NOT NULL DEFAULT 'USD', \
         status VARCHAR(255) NOT NULL, is_test BOOLEAN NOT NULL DEFAULT FALSE, locale VARCHAR(5) NOT NULL, \
         created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("CREATE TABLE contracts (id BIGSERIAL PRIMARY KEY, quote_snapshot JSONB NOT NULL)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO service_categories (name, slug, sort_order) VALUES ('Web', 'web', 1)")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO product_types (service_category_id, name, slug, base_price_usd, base_days_min, base_days_max, sort_order) \
         VALUES (1, 'Legacy Landing Page', 'legacy-landing', 350, 5, 7, 1)",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO quotes (user_id, product_type_id, estimated_price_min, estimated_price_max, estimated_days_min, estimated_days_max, status, locale) \
         VALUES (1, 1, 350, 402.50, 5, 7, 'saved', 'en')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let frozen_snapshot = json!({
        "product_type_name": "Legacy Landing Page",
        "price_usd": 402.5,
        "estimated_days_min": 5,
        "estimated_days_max": 7,
        "modifiers": ["Full stack"],
        "technologies": ["Next.js"]
    });
    sqlx::query("INSERT INTO contracts (quote_snapshot) VALUES ($1)")
        .bind(&frozen_snapshot)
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
    sqlx::raw_sql(include_str!(
        "../migrations/20260802000000_browser_auth.sql"
    ))
    .execute(&pool)
    .await
    .unwrap();
    let existing_user: (String, String, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT name, email, password, avatar_media_id FROM users WHERE email = 'legacy@example.test'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        existing_user,
        (
            "Legacy User".into(),
            "legacy@example.test".into(),
            Some("old-hash".into()),
            Some(1)
        )
    );
    assert!(sqlx::query_scalar::<_, bool>(
        "SELECT is_nullable = 'YES' FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'users' AND column_name = 'password'",
    )
    .fetch_one(&pool)
    .await
    .unwrap());
    let legacy_client_roles: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM roles WHERE name = 'client' AND guard_name = 'web'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(legacy_client_roles, 1);
    let preserved_quote: (i64, String) =
        sqlx::query_as("SELECT user_id, estimated_price_max::text FROM quotes WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved_quote, (1, "402.50".to_owned()));
    let preserved_snapshot: Value =
        sqlx::query_scalar("SELECT quote_snapshot FROM contracts WHERE id = 1")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(preserved_snapshot, frozen_snapshot);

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
    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let login_rate_ip = format!("auth-integration-{run_id}");
    let quote_rate_ip = format!("quote-integration-{run_id}");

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

    let (status, _, csrf_cookies) = response_json_and_headers(
        &router,
        Request::get("/sanctum/csrf-cookie")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    let csrf_token = response_cookie(&csrf_cookies, "XSRF-TOKEN");
    let (status, registered, registered_cookies) = response_json_and_headers(
        &router,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .header("cookie", format!("XSRF-TOKEN={csrf_token}"))
            .header("x-xsrf-token", &csrf_token)
            .body(Body::from(
                json!({
                    "name": "Quote Tester",
                    "email": "quote-tester@example.test",
                    "password": "Passw0rd!123",
                    "password_confirmation": "Passw0rd!123"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(registered["data"]["user"]["roles"], json!(["client"]));
    assert!(registered["data"]["user"].get("password").is_none());
    let session_cookie = response_cookie(&registered_cookies, "portfolio_session");
    assert!(
        registered_cookies
            .iter()
            .any(|cookie| cookie.starts_with("portfolio_session=") && cookie.contains("HttpOnly"))
    );
    let saved_password_hash: String =
        sqlx::query_scalar("SELECT password FROM users WHERE email = 'quote-tester@example.test'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(saved_password_hash.starts_with("$argon2id$"));
    let stored_session_hash: Vec<u8> = sqlx::query_scalar(
        "SELECT token_hash FROM browser_sessions WHERE user_id = (\
         SELECT id FROM users WHERE email = 'quote-tester@example.test')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(stored_session_hash.len(), 32);
    let stored_session_hash_hex = stored_session_hash
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_ne!(stored_session_hash_hex, session_cookie);

    let (status, current_user) = response_json(
        &router,
        Request::get("/api/v1/auth/user")
            .header("cookie", format!("portfolio_session={session_cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(current_user["data"]["email"], "quote-tester@example.test");
    let (status, _, refreshed_csrf_cookies) = response_json_and_headers(
        &router,
        Request::get("/sanctum/csrf-cookie")
            .header("cookie", format!("portfolio_session={session_cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    let refreshed_csrf = response_cookie(&refreshed_csrf_cookies, "XSRF-TOKEN");
    assert_ne!(csrf_token, refreshed_csrf);
    let (status, stale_csrf) = response_json(
        &router,
        Request::post("/api/v1/auth/logout")
            .header(
                "cookie",
                format!("portfolio_session={session_cookie}; XSRF-TOKEN={csrf_token}"),
            )
            .header("x-xsrf-token", &csrf_token)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    assert!(stale_csrf["errors"].is_array());
    let (status, _) = response_json(
        &router,
        Request::post("/api/v1/auth/logout")
            .header(
                "cookie",
                format!("portfolio_session={session_cookie}; XSRF-TOKEN={refreshed_csrf}"),
            )
            .header("x-xsrf-token", &refreshed_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let (status, _) = response_json(
        &router,
        Request::get("/api/v1/auth/user")
            .header("cookie", format!("portfolio_session={session_cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);

    let legacy_bcrypt = bcrypt::hash("LegacyPass123", 4)
        .unwrap()
        .replace("$2b$", "$2y$");
    sqlx::query("UPDATE users SET password = $1 WHERE email = 'legacy@example.test'")
        .bind(legacy_bcrypt)
        .execute(&pool)
        .await
        .unwrap();
    let (status, _, legacy_csrf_cookies) = response_json_and_headers(
        &router,
        Request::get("/sanctum/csrf-cookie")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    let legacy_csrf = response_cookie(&legacy_csrf_cookies, "XSRF-TOKEN");
    let (status, legacy_login, legacy_cookies) = response_json_and_headers(
        &router,
        Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .header("x-forwarded-for", "192.0.2.53")
            .header("cookie", format!("XSRF-TOKEN={legacy_csrf}"))
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({"email": "legacy@example.test", "password": "LegacyPass123"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(legacy_login["data"]["user"]["email"], "legacy@example.test");
    assert!(
        sqlx::query_scalar::<_, String>(
            "SELECT password FROM users WHERE email = 'legacy@example.test'",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
        .starts_with("$argon2id$")
    );
    assert!(
        legacy_cookies
            .iter()
            .any(|cookie| cookie.starts_with("portfolio_session=") && cookie.contains("HttpOnly"))
    );
    for attempt in 0..5 {
        let (status, invalid) = response_json(
            &router,
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .header("x-forwarded-for", &login_rate_ip)
                .header("cookie", format!("XSRF-TOKEN={legacy_csrf}"))
                .header("x-xsrf-token", &legacy_csrf)
                .body(Body::from(
                    json!({"email": "unknown@example.test", "password": "WrongPassword123"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            invalid["errors"][0], "Invalid credentials",
            "attempt {attempt}"
        );
    }
    let (status, rate_limited) = response_json(
        &router,
        Request::post("/api/v1/auth/login")
            .header("content-type", "application/json")
            .header("x-forwarded-for", &login_rate_ip)
            .header("cookie", format!("XSRF-TOKEN={legacy_csrf}"))
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({"email": "unknown@example.test", "password": "WrongPassword123"})
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    assert!(rate_limited["errors"].is_array());

    for index in 0..30 {
        let (status, _) = response_json(
            &router,
            Request::post("/api/v1/quotes/calculate")
                .header("content-type", "application/json")
                .header("x-forwarded-for", &quote_rate_ip)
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
            .header("x-forwarded-for", &quote_rate_ip)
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
