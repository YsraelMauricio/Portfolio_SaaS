use axum::{body::Body, extract::ConnectInfo, http::Request};
use hmac::{Hmac, KeyInit, Mac};
use portfolio_saas::{
    AppState, PaymentWebhookConfig, anonymize_expired_accounts, build_router,
    refresh_dashboard_metrics,
};
use redis::Client as RedisClient;
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::net::SocketAddr;
use totp_rs::{Builder, Secret};
use tower::ServiceExt;

#[derive(sqlx::FromRow)]
struct AnonymizedAccount {
    name: String,
    email: String,
    password: Option<String>,
    remember_token: Option<String>,
    two_factor_secret: Option<String>,
    two_factor_enabled: bool,
    exit_survey_reason: Option<String>,
    anonymized_at: Option<chrono::NaiveDateTime>,
}

async fn response_json(
    router: &axum::Router,
    request: Request<Body>,
) -> (axum::http::StatusCode, Value) {
    let (status, body, _) = response_json_and_headers(router, request).await;
    (status, body)
}

async fn response_json_and_headers(
    router: &axum::Router,
    mut request: Request<Body>,
) -> (axum::http::StatusCode, Value, Vec<String>) {
    let peer = request
        .headers()
        .get("x-test-peer")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<SocketAddr>().ok())
        .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 4000)));
    request.headers_mut().remove("x-test-peer");
    request.extensions_mut().insert(ConnectInfo(peer));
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

fn multipart_upload(filename: &str, mime_type: &str, content: &[u8]) -> (String, Vec<u8>) {
    multipart_upload_field("file", filename, mime_type, content)
}

fn multipart_upload_field(
    field_name: &str,
    filename: &str,
    mime_type: &str,
    content: &[u8],
) -> (String, Vec<u8>) {
    let boundary = "portfolio-test-boundary";
    let mut body = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"{field_name}\"; filename=\"{filename}\"\r\nContent-Type: {mime_type}\r\n\r\n"
    )
    .into_bytes();
    body.extend_from_slice(content);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (boundary.to_owned(), body)
}

fn test_hmac_sha256(secret: &[u8], message: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).unwrap();
    mac.update(message);
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn test_hmac_sha512(secret: &[u8], message: &[u8]) -> String {
    let mut mac = Hmac::<Sha512>::new_from_slice(secret).unwrap();
    mac.update(message);
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
    sqlx::query(
        "INSERT INTO profile_links (key, url, visible, sort_order) \
         VALUES ('github', 'https://github.com/example', TRUE, 1), \
                ('linkedin', 'https://linkedin.com/in/example', FALSE, 2)",
    )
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
    sqlx::query(
        "CREATE TABLE projects (id BIGSERIAL PRIMARY KEY, quote_id BIGINT REFERENCES quotes(id) ON DELETE SET NULL, \
         user_id BIGINT NOT NULL REFERENCES users(id), status VARCHAR(255) NOT NULL, \
         actual_start_date DATE, confirmed_delivery_date DATE, actual_delivery_date DATE, \
         paused_days INTEGER NOT NULL DEFAULT 0, scope_changed BOOLEAN NOT NULL DEFAULT FALSE, \
         is_test BOOLEAN NOT NULL DEFAULT FALSE, created_at TIMESTAMP NOT NULL DEFAULT now(), \
         updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE profile_links (id BIGSERIAL PRIMARY KEY, key VARCHAR(255) NOT NULL, url VARCHAR(255) NOT NULL, \
         visible BOOLEAN NOT NULL, sort_order INTEGER NOT NULL, created_at TIMESTAMP NOT NULL DEFAULT now(), \
         updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE testimonials (id BIGSERIAL PRIMARY KEY, client_name VARCHAR(255) NOT NULL, \
         company_role VARCHAR(255), content TEXT NOT NULL, rating SMALLINT, \
         project_id BIGINT REFERENCES projects(id) ON DELETE SET NULL, avatar_media_id BIGINT REFERENCES media(id) ON DELETE SET NULL, \
         status VARCHAR(255) NOT NULL, created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "CREATE TABLE contracts (id BIGSERIAL PRIMARY KEY, project_id BIGINT NOT NULL REFERENCES projects(id), \
         quote_snapshot JSONB NOT NULL, status VARCHAR(255) NOT NULL, documenso_document_id VARCHAR(255), \
         generated_at TIMESTAMP, approved_by_admin_at TIMESTAMP, sent_at TIMESTAMP, signed_at TIMESTAMP, \
         cancelled_at TIMESTAMP, pdf_media_id BIGINT, is_test BOOLEAN NOT NULL DEFAULT FALSE, \
         created_at TIMESTAMP NOT NULL DEFAULT now(), updated_at TIMESTAMP NOT NULL DEFAULT now())",
    )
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
    sqlx::query("INSERT INTO projects (quote_id, user_id, status) VALUES (1, 1, 'submitted')")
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
    sqlx::query(
        "INSERT INTO contracts (project_id, quote_snapshot, status) VALUES (1, $1, 'draft')",
    )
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
    sqlx::raw_sql(include_str!(
        "../migrations/20260803000000_admin_session_verification.sql"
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
    sqlx::query(
        "INSERT INTO settings (key, value) VALUES \
         ('contact_email', 'hello@example.test'), ('bank_account_number', 'private-account'), \
         ('next_available_start_date', '2026-09-01')",
    )
    .execute(&pool)
    .await
    .unwrap();
    let blog_post_id: i64 = sqlx::query_scalar(
        "INSERT INTO blog_posts (author_id, slug, pillar, status, published_at) \
         VALUES (1, 'welcome-to-the-portfolio', 'educational', 'published', now()) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO blog_post_translations (blog_post_id, locale, title, summary, content, meta_title, meta_description) \
         VALUES ($1, 'en', 'Welcome', 'A brief introduction.', 'Full article body.', 'Welcome SEO', 'Welcome description')",
    )
    .bind(blog_post_id)
    .execute(&pool)
    .await
    .unwrap();
    let portfolio_project_id: i64 = sqlx::query_scalar(
        "INSERT INTO portfolio_projects (slug, technologies, is_this_platform, sort_order) \
         VALUES ('portfolio-platform', '[\"Rust\", \"Next.js\"]', TRUE, 1) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO portfolio_project_translations (portfolio_project_id, locale, title, description, key_result) \
         VALUES ($1, 'en', 'Portfolio Platform', 'A multilingual client portal.', '+40% conversion')",
    )
    .bind(portfolio_project_id)
    .execute(&pool)
    .await
    .unwrap();
    let redis = RedisClient::open(redis_url.clone())
        .unwrap()
        .get_connection_manager()
        .await
        .unwrap();
    let state = AppState::new(pool.clone(), "http://localhost:3000")
        .unwrap()
        .with_rate_limiter(redis)
        .with_payment_webhook_config(PaymentWebhookConfig {
            openbcb_api_token: Some("openbcb-integration-secret".into()),
            binance_pay_secret_key: Some("binance-integration-secret".into()),
            paypal_webhook_id: Some("paypal-integration-webhook".into()),
            paypal_client_secret: Some("paypal-integration-secret".into()),
            paypal_client_id: None,
        });
    let router = build_router(state);
    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let login_rate_ip = format!("198.51.100.{}", (run_id % 200) + 1);
    let quote_rate_ip = format!("203.0.113.{}", ((run_id / 200) % 200) + 1);

    let (status, public_links) = response_json(
        &router,
        Request::get("/api/v1/profile-links")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_links["data"].as_array().unwrap().len(), 1);
    assert_eq!(public_links["data"][0]["key"], "github");
    let (status, safe_settings) = response_json(
        &router,
        Request::get("/api/v1/settings/public")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(safe_settings["data"]["contact_email"], "hello@example.test");
    assert_eq!(
        safe_settings["data"].get("bank_account_number"),
        None,
        "private payment settings must not be public"
    );
    let (status, public_testimonials) = response_json(
        &router,
        Request::get("/api/v1/testimonials")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_testimonials["data"].as_array().unwrap().len(), 0);
    let (status, posts) = response_json(
        &router,
        Request::get("/api/v1/blog/posts?locale=en&pillar=educational")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(posts["meta"]["total"], 1);
    assert_eq!(posts["data"][0]["translations"][0]["title"], "Welcome");
    let (status, blog_post) = response_json(
        &router,
        Request::get("/api/v1/blog/posts/welcome-to-the-portfolio?locale=en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        blog_post["data"]["translations"][0]["content"],
        "Full article body."
    );
    assert_eq!(blog_post["data"]["comments"].as_array().unwrap().len(), 0);
    let (status, public_portfolio) = response_json(
        &router,
        Request::get("/api/v1/portfolio?locale=en&tag=Rust")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_portfolio["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        public_portfolio["data"][0]["translations"][0]["title"],
        "Portfolio Platform"
    );
    let (status, public_project) = response_json(
        &router,
        Request::get("/api/v1/portfolio/portfolio-platform?locale=en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_project["data"]["is_this_platform"], true);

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
    assert_eq!(date["data"]["next_available_start_date"], "2026-09-01");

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
    let (status, client_admin_denied) = response_json(
        &router,
        Request::get("/api/v1/admin/profile-links")
            .header("cookie", format!("portfolio_session={session_cookie}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    assert!(client_admin_denied["errors"].is_array());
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
            .header("x-test-peer", "192.0.2.53:4000")
            .header("x-real-ip", "203.0.113.240")
            .header("x-forwarded-for", "198.51.100.255")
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
    let legacy_session = response_cookie(&legacy_cookies, "portfolio_session");
    let (status, submitted_comment, _) = response_json_and_headers(
        &router,
        Request::post(format!("/api/v1/blog/posts/{blog_post_id}/comments"))
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(json!({"content": "Helpful post."}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(submitted_comment["data"]["status"], "pending");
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
    let (status, submitted_testimonial, _) = response_json_and_headers(
        &router,
        Request::post("/api/v1/testimonials")
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({
                    "client_name": "Legacy User",
                    "company_role": "Founder",
                    "content": "Clear communication and excellent delivery.",
                    "rating": 5
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(submitted_testimonial["data"]["status"], "pending");

    let admin_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, two_factor_enabled) \
         VALUES ('Admin User', 'admin@example.test', NULL, TRUE) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO model_has_roles (role_id, model_type, model_id) \
         SELECT id, $1, $2 FROM roles WHERE name = 'admin' AND guard_name = 'web'",
    )
    .bind("App\\Models\\User")
    .bind(admin_id)
    .execute(&pool)
    .await
    .unwrap();
    let admin_token = "a1".repeat(32);
    let admin_csrf = "b2".repeat(32);
    sqlx::query(
        "INSERT INTO browser_sessions (token_hash, csrf_hash, user_id, expires_at, two_factor_verified_at) \
         VALUES ($1, $2, $3, now() + INTERVAL '1 hour', now())",
    )
    .bind(Sha256::digest(admin_token.as_bytes()).to_vec())
    .bind(Sha256::digest(admin_csrf.as_bytes()).to_vec())
    .bind(admin_id)
    .execute(&pool)
    .await
    .unwrap();
    let admin_cookie = format!("portfolio_session={admin_token}; XSRF-TOKEN={admin_csrf}");
    let totp_admin_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, two_factor_enabled) \
         VALUES ('TOTP Admin', 'totp-admin@example.test', NULL, FALSE) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO model_has_roles (role_id, model_type, model_id) \
         SELECT id, $1, $2 FROM roles WHERE name = 'admin' AND guard_name = 'web'",
    )
    .bind("App\\Models\\User")
    .bind(totp_admin_id)
    .execute(&pool)
    .await
    .unwrap();
    let totp_token = "c3".repeat(32);
    let totp_csrf = "d4".repeat(32);
    sqlx::query(
        "INSERT INTO browser_sessions (token_hash, csrf_hash, user_id, expires_at) \
         VALUES ($1, $2, $3, now() + INTERVAL '1 hour')",
    )
    .bind(Sha256::digest(totp_token.as_bytes()).to_vec())
    .bind(Sha256::digest(totp_csrf.as_bytes()).to_vec())
    .bind(totp_admin_id)
    .execute(&pool)
    .await
    .unwrap();
    let totp_cookie = format!("portfolio_session={totp_token}; XSRF-TOKEN={totp_csrf}");
    let (status, setup) = response_json(
        &router,
        Request::post("/api/v1/auth/2fa/enable")
            .header("cookie", &totp_cookie)
            .header("x-xsrf-token", &totp_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let secret = setup["data"]["secret"].as_str().unwrap();
    let totp = Builder::new()
        .with_secret(Secret::try_from_base32(secret).unwrap())
        .build()
        .unwrap();
    let valid_code = totp.generate_current().to_string();
    let invalid_code = (0..1_000_000)
        .map(|code| format!("{code:06}"))
        .find(|code| totp.check_current(code).is_none())
        .unwrap();
    let verification_request = |code: &str| {
        Request::post("/api/v1/auth/2fa/verify")
            .header("content-type", "application/json")
            .header("cookie", &totp_cookie)
            .header("x-xsrf-token", &totp_csrf)
            .body(Body::from(json!({"code": code}).to_string()))
            .unwrap()
    };
    for attempt in 0..5 {
        let (status, _) = response_json(&router, verification_request(&invalid_code)).await;
        let expected = if attempt == 4 {
            axum::http::StatusCode::TOO_MANY_REQUESTS
        } else {
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        };
        assert_eq!(status, expected, "invalid TOTP attempt {attempt}");
    }
    let totp_rate_key = format!("rate:auth:2fa:verify:{totp_admin_id}");
    let mut redis_connection = RedisClient::open(redis_url)
        .unwrap()
        .get_connection_manager()
        .await
        .unwrap();
    let ttl: i64 = redis::cmd("TTL")
        .arg(&totp_rate_key)
        .query_async(&mut redis_connection)
        .await
        .unwrap();
    assert!(
        (1..=600).contains(&ttl),
        "2FA lockout expires within ten minutes"
    );
    let (status, _) = response_json(&router, verification_request(&valid_code)).await;
    assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    let remaining: i64 = redis::cmd("EXISTS")
        .arg(&totp_rate_key)
        .query_async(&mut redis_connection)
        .await
        .unwrap();
    assert_eq!(remaining, 1, "a valid code cannot clear an active lockout");

    let _: i64 = redis::cmd("EXPIRE")
        .arg(&totp_rate_key)
        .arg(1)
        .query_async(&mut redis_connection)
        .await
        .unwrap();
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let remaining: i64 = redis::cmd("EXISTS")
        .arg(&totp_rate_key)
        .query_async(&mut redis_connection)
        .await
        .unwrap();
    assert_eq!(remaining, 0, "the lockout expires with its Redis key");

    let valid_code_after_expiry = totp.generate_current().to_string();
    let (status, verified) =
        response_json(&router, verification_request(&valid_code_after_expiry)).await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(verified["data"]["message"].is_string());
    let remaining: i64 = redis::cmd("EXISTS")
        .arg(&totp_rate_key)
        .query_async(&mut redis_connection)
        .await
        .unwrap();
    assert_eq!(remaining, 0, "successful verification clears the limiter");
    for attempt in 0..4 {
        let (status, _) = response_json(&router, verification_request(&invalid_code)).await;
        assert_eq!(
            status,
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "after reset {attempt}"
        );
    }
    let (status, _) = response_json(&router, verification_request(&invalid_code)).await;
    assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    let development_project_ids = sqlx::query_scalar::<_, i64>(
        "INSERT INTO projects (user_id, status, is_test) VALUES ($1, 'in_development', FALSE), \
         ($1, 'in_development', FALSE), ($1, 'in_development', TRUE) RETURNING id",
    )
    .bind(admin_id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(development_project_ids.len(), 3);
    let delivered_project_id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (user_id, status, actual_start_date, actual_delivery_date) \
         VALUES ($1, 'delivered', current_date - 30, current_date - 5) RETURNING id",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO projects (user_id, status) VALUES ($1, 'submitted')")
        .bind(admin_id)
        .execute(&pool)
        .await
        .unwrap();
    let pending_contract_id: i64 = sqlx::query_scalar(
        "INSERT INTO contracts (project_id, quote_snapshot, status) \
         VALUES ($1, '{\"product_type_name\":\"Portal\",\"price_usd\":1500}', 'draft') RETURNING id",
    )
    .bind(development_project_ids[0])
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO payments (project_id, contract_id, amount_usd, method, status, is_test) \
         VALUES ($1, $2, 1500, 'bank_transfer', 'confirmed', FALSE), \
         ($1, $2, 5000, 'bank_transfer', 'confirmed', TRUE)",
    )
    .bind(delivered_project_id)
    .bind(pending_contract_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO quotes (user_id, product_type_id, estimated_price_min, estimated_price_max, \
         estimated_days_min, estimated_days_max, status, is_test, locale) \
         VALUES ($1, 1, 350, 402.50, 5, 7, 'sent_as_lead', FALSE, 'en')",
    )
    .bind(admin_id)
    .execute(&pool)
    .await
    .unwrap();
    let recalibration_project_id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (user_id, status, confirmed_delivery_date, actual_delivery_date, scope_changed) \
         VALUES ($1, 'delivered', current_date - 10, current_date + 5, FALSE) RETURNING id",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO contracts (project_id, quote_snapshot, status, signed_at, is_test) \
         VALUES ($1, '{\"product_type_name\":\"E-commerce\",\"price_usd\":3000}', 'signed', now(), FALSE)",
    )
    .bind(recalibration_project_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (name, email, password, deleted_at) VALUES \
         ('Deleted User', 'deleted@example.test', NULL, now() - INTERVAL '1 day')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (name, email, password, deleted_at) VALUES \
         ('Expired but not anonymized', 'expired@example.test', NULL, now() - INTERVAL '61 days')",
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO users (name, email, password, deleted_at, anonymized_at) VALUES \
         ('Anonymized User', 'anonymous@example.test', NULL, now() - INTERVAL '30 days', now())",
    )
    .execute(&pool)
    .await
    .unwrap();
    refresh_dashboard_metrics(&pool).await.unwrap();
    let legacy_user_id: i64 =
        sqlx::query_scalar("SELECT id FROM users WHERE email = 'legacy@example.test'")
            .fetch_one(&pool)
            .await
            .unwrap();
    let export_quote_id: i64 = sqlx::query_scalar(
        "INSERT INTO quotes (user_id, product_type_id, estimated_price_min, estimated_price_max, \
         estimated_days_min, estimated_days_max, status, locale) \
         VALUES ($1, 1, 350, 402.50, 5, 7, 'saved', 'en') RETURNING id",
    )
    .bind(legacy_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let export_project_id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (quote_id, user_id, status) VALUES ($1, $2, 'in_development') RETURNING id",
    )
    .bind(export_quote_id)
    .bind(legacy_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_milestones (project_id, name, estimated_date, sort_order) \
         VALUES ($1, 'Launch', current_date + 7, 1)",
    )
    .bind(export_project_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO contracts (project_id, quote_snapshot, status) \
         VALUES ($1, '{\"product_type_name\":\"Landing page\",\"price_usd\":402.5}', 'draft')",
    )
    .bind(export_project_id)
    .execute(&pool)
    .await
    .unwrap();
    let (status, dashboard_metrics) = response_json(
        &router,
        Request::get("/api/v1/admin/dashboard/metrics")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        dashboard_metrics["data"]["projects_by_status"]["in_development"],
        2
    );
    assert_eq!(
        dashboard_metrics["data"]["projects_by_status"]["delivered"],
        2
    );
    assert_eq!(dashboard_metrics["data"]["total_revenue"], 1500.0);
    assert_eq!(dashboard_metrics["data"]["pending_contracts"], 1);
    assert_eq!(dashboard_metrics["data"]["new_leads_this_month"], 1);
    assert_eq!(dashboard_metrics["data"]["average_delivery_days"], 25.0);
    let (status, recalibration) = response_json(
        &router,
        Request::get("/api/v1/admin/dashboard/recalibration")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(recalibration["data"].as_array().unwrap().len(), 1);
    assert_eq!(recalibration["data"][0]["product_type_name"], "E-commerce");
    assert_eq!(recalibration["data"][0]["deviation_days"], 15);
    let (status, deleted_users) = response_json(
        &router,
        Request::get("/api/v1/admin/deleted-users")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(deleted_users["data"].as_array().unwrap().len(), 1);
    assert_eq!(deleted_users["data"][0]["name"], "Deleted User");
    assert!(
        deleted_users["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|user| user["email"] != "expired@example.test")
    );
    sqlx::query("DELETE FROM users WHERE email = 'expired@example.test'")
        .execute(&pool)
        .await
        .unwrap();
    let (status, account_export) = response_json(
        &router,
        Request::get("/api/v1/account/export")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        account_export["data"]["user"]["email"],
        "legacy@example.test"
    );
    assert_eq!(
        account_export["data"]["quotes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        account_export["data"]["projects"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        account_export["data"]["projects"][0]["milestones"][0]["name"],
        "Launch"
    );
    assert_eq!(
        account_export["data"]["projects"][0]["contracts"][0]["quote_snapshot"]["product_type_name"],
        "Landing page"
    );
    let client_project_id: i64 = sqlx::query_scalar(
        "INSERT INTO projects (user_id, status) VALUES ($1, 'in_development') RETURNING id",
    )
    .bind(legacy_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let (status, client_projects) = response_json(
        &router,
        Request::get("/api/v1/projects?page=1&per_page=20")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        client_projects["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|project| project["id"] == client_project_id)
    );
    let (status, new_milestone) = response_json(
        &router,
        Request::post(format!(
            "/api/v1/admin/projects/{client_project_id}/milestones"
        ))
        .header("content-type", "application/json")
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::from(
            json!({
                "name": "Client review",
                "estimated_date": "2026-09-01",
                "completed_date": null,
                "sort_order": 1
            })
            .to_string(),
        ))
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(new_milestone["data"]["name"], "Client review");
    let (status, client_project) = response_json(
        &router,
        Request::get(format!("/api/v1/projects/{client_project_id}"))
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        client_project["data"]["milestones"][0]["name"],
        "Client review"
    );
    let (status, paused_project) = response_json(
        &router,
        Request::patch(format!(
            "/api/v1/admin/projects/{client_project_id}/pause-clock"
        ))
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(paused_project["data"]["paused_days"], 1);
    let (status, delivered_project) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/projects/{client_project_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"status": "delivered", "scope_changed": true}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(delivered_project["data"]["status"], "delivered");
    assert_eq!(delivered_project["data"]["scope_changed"], true);
    assert!(delivered_project["data"]["actual_delivery_date"].is_string());
    let (status, terminal_project) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/projects/{client_project_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(json!({"status": "in_development"}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(terminal_project["errors"].is_array());
    let (status, quote_contract) = response_json(
        &router,
        Request::post("/api/v1/admin/contracts")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"project_id": export_project_id}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(quote_contract["data"]["status"], "draft");
    assert_eq!(
        quote_contract["data"]["quote_snapshot"]["product_type_name"],
        "Landing page"
    );
    assert_eq!(quote_contract["data"]["quote_snapshot"]["price_usd"], 402.5);
    assert_eq!(quote_contract["data"]["project"]["user_id"], legacy_user_id);
    let quote_contract_id = quote_contract["data"]["id"].as_i64().unwrap();
    let (status, visible_contract) = response_json(
        &router,
        Request::get(format!("/api/v1/contracts/{quote_contract_id}"))
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(visible_contract["data"]["id"], quote_contract_id);
    let (status, sent_contract) = response_json(
        &router,
        Request::post(format!(
            "/api/v1/admin/contracts/{quote_contract_id}/approve-send"
        ))
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(sent_contract["data"]["status"], "sent");
    assert!(
        sent_contract["data"]["documenso_document_id"]
            .as_str()
            .unwrap()
            .starts_with("DOCUMENSO_MOCK_")
    );
    assert!(sent_contract["data"]["approved_by_admin_at"].is_string());
    assert!(sent_contract["data"]["sent_at"].is_string());
    let (status, custom_contract) = response_json(
        &router,
        Request::post("/api/v1/admin/contracts")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "project_id": client_project_id,
                    "quote_snapshot_override": {
                        "product_type_name": "Custom portal",
                        "price_usd": 1800,
                        "estimated_days_min": 12,
                        "estimated_days_max": 18,
                        "modifiers": ["Client dashboard"],
                        "technologies": ["Rust", "Next.js"]
                    }
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(
        custom_contract["data"]["quote_snapshot"]["technologies"][0],
        "Rust"
    );
    let custom_contract_id = custom_contract["data"]["id"].as_i64().unwrap();
    let (status, cancelled_contract) = response_json(
        &router,
        Request::patch(format!(
            "/api/v1/admin/contracts/{custom_contract_id}/cancel"
        ))
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(cancelled_contract["data"]["status"], "cancelled");
    let (status, inaccessible_contract) = response_json(
        &router,
        Request::get(format!("/api/v1/contracts/{pending_contract_id}"))
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    assert!(inaccessible_contract["errors"].is_array());
    let (status, unsigned_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({"project_id": client_project_id, "method": "paypal"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(unsigned_payment["errors"].is_array());
    let (status, mismatched_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "project_id": recalibration_project_id,
                    "method": "qr_bcb",
                    "amount_usd": 2000
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(mismatched_payment["errors"].is_array());
    let (status, qr_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"project_id": recalibration_project_id, "method": "qr_bcb"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(qr_payment["data"]["payment"]["amount_usd"], 3000.0);
    assert_eq!(qr_payment["data"]["payment"]["local_currency"], "BOB");
    assert!(qr_payment["data"]["provider_data"]["qr_code_url"].is_string());
    let (status, second_qr_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"project_id": recalibration_project_id, "method": "qr_bcb"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_ne!(
        qr_payment["data"]["provider_data"]["provider_checkout_id"],
        second_qr_payment["data"]["provider_data"]["provider_checkout_id"]
    );
    let (status, bank_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "project_id": recalibration_project_id,
                    "method": "bank_transfer",
                    "exchange_rate_override": 7
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(bank_payment["data"]["payment"]["amount_local"], 21000.0);
    assert_eq!(
        bank_payment["data"]["payment"]["exchange_rate_overridden_by_admin_id"],
        admin_id
    );
    assert_eq!(
        bank_payment["data"]["provider_data"]["account_details"]["account_number"],
        "private-account"
    );
    let bank_payment_id = bank_payment["data"]["payment"]["id"].as_i64().unwrap();
    let (boundary, invalid_proof_body) = multipart_upload_field(
        "proof",
        "proof.pdf",
        "application/pdf",
        b"This does not contain a PDF signature.",
    );
    let invalid_proof = router
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/payments/{bank_payment_id}/proof"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("cookie", &admin_cookie)
                .header("x-xsrf-token", &admin_csrf)
                .body(Body::from(invalid_proof_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        invalid_proof.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    let (boundary, unauthorized_proof_body) = multipart_upload_field(
        "proof",
        "proof.pdf",
        "application/pdf",
        b"%PDF-1.7\nPrivate proof fixture.\n",
    );
    let unauthorized_proof = router
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/payments/{bank_payment_id}/proof"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header(
                    "cookie",
                    format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
                )
                .header("x-xsrf-token", &legacy_csrf)
                .body(Body::from(unauthorized_proof_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        unauthorized_proof.status(),
        axum::http::StatusCode::NOT_FOUND
    );
    let (boundary, valid_proof_body) = multipart_upload_field(
        "proof",
        "proof.pdf",
        "application/pdf",
        b"%PDF-1.7\nPrivate proof fixture.\n",
    );
    let (status, uploaded_proof) = response_json(
        &router,
        Request::post(format!("/api/v1/payments/{bank_payment_id}/proof"))
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(valid_proof_body))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        uploaded_proof["data"]["proof"]["mime_type"],
        "application/pdf"
    );
    assert!(uploaded_proof["data"]["payment"]["proof_media_id"].is_number());
    let proof_download = router
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/payments/{bank_payment_id}/proof"))
                .header("cookie", &admin_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proof_download.status(), axum::http::StatusCode::OK);
    assert_eq!(proof_download.headers()["content-type"], "application/pdf");
    let proof_download_body = http_body_util::BodyExt::collect(proof_download.into_body())
        .await
        .unwrap()
        .to_bytes();
    assert!(proof_download_body.starts_with(b"%PDF-1.7"));
    let unauthorized_proof_download = router
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/payments/{bank_payment_id}/proof"))
                .header(
                    "cookie",
                    format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        unauthorized_proof_download.status(),
        axum::http::StatusCode::NOT_FOUND
    );
    let (status, confirmed_payment) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/payments/{bank_payment_id}/confirm"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"exchange_rate_override": 7.5}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(confirmed_payment["data"]["status"], "confirmed");
    assert_eq!(confirmed_payment["data"]["exchange_rate_used"], 7.5);
    assert_eq!(confirmed_payment["data"]["amount_local"], 22500.0);
    assert_eq!(confirmed_payment["data"]["confirmed_by_admin_id"], admin_id);
    assert!(confirmed_payment["data"]["paid_at"].is_string());
    let (boundary, confirmed_proof_body) = multipart_upload_field(
        "proof",
        "late-proof.pdf",
        "application/pdf",
        b"%PDF-1.7\nLate proof fixture.\n",
    );
    let confirmed_proof = router
        .clone()
        .oneshot(
            Request::post(format!("/api/v1/payments/{bank_payment_id}/proof"))
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("cookie", &admin_cookie)
                .header("x-xsrf-token", &admin_csrf)
                .body(Body::from(confirmed_proof_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        confirmed_proof.status(),
        axum::http::StatusCode::UNPROCESSABLE_ENTITY
    );
    let qr_payment_id = qr_payment["data"]["payment"]["id"].as_i64().unwrap();
    let (status, unsupported_confirmation) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/payments/{qr_payment_id}/confirm"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from("{}"))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(unsupported_confirmation["errors"].is_array());
    let invalid_webhook = router
        .clone()
        .oneshot(
            Request::post("/webhooks/payments/openbcb")
                .header("x-openbcb-signature", "00")
                .body(Body::from("not-json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        invalid_webhook.status(),
        axum::http::StatusCode::UNAUTHORIZED
    );
    let second_qr_event = json!({
        "transaction_id": "openbcb-integration-transaction",
        "project_id": recalibration_project_id,
        "provider_checkout_id": second_qr_payment["data"]["provider_data"]["provider_checkout_id"],
        "event": "completed",
        "amount_usd": 3000,
        "amount_local": second_qr_payment["data"]["payment"]["amount_local"],
        "exchange_rate": second_qr_payment["data"]["payment"]["exchange_rate_used"]
    })
    .to_string();
    let openbcb_signature =
        test_hmac_sha256(b"openbcb-integration-secret", second_qr_event.as_bytes());
    let duplicate_requests = || {
        Request::post("/webhooks/payments/openbcb")
            .header("content-type", "application/json")
            .header("x-openbcb-signature", &openbcb_signature)
            .body(Body::from(second_qr_event.clone()))
            .unwrap()
    };
    let (duplicate_one, duplicate_two) = tokio::join!(
        response_json(&router, duplicate_requests()),
        response_json(&router, duplicate_requests()),
    );
    let (duplicate_one_status, duplicate_one_body) = duplicate_one;
    let (duplicate_two_status, duplicate_two_body) = duplicate_two;
    assert_eq!(duplicate_one_status, axum::http::StatusCode::OK);
    assert_eq!(duplicate_two_status, axum::http::StatusCode::OK);
    assert_eq!(
        [
            duplicate_one_body["duplicate"].as_bool(),
            duplicate_two_body["duplicate"].as_bool()
        ]
        .into_iter()
        .filter(|duplicate| *duplicate == Some(true))
        .count(),
        1
    );
    assert_eq!(
        [
            duplicate_one_body["data"]["id"].as_i64(),
            duplicate_two_body["data"]["id"].as_i64()
        ],
        [
            second_qr_payment["data"]["payment"]["id"].as_i64(),
            second_qr_payment["data"]["payment"]["id"].as_i64()
        ]
    );
    let (status, binance_payment) = response_json(
        &router,
        Request::post("/api/v1/payments/initiate")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"project_id": recalibration_project_id, "method": "binance_pay"})
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let binance_payment_id = binance_payment["data"]["payment"]["id"].as_i64().unwrap();
    let colliding_binance_event = json!({
        "bizData": {
            "prepayId": "openbcb-integration-transaction",
            "merchantTradeNo": binance_payment["data"]["provider_data"]["provider_checkout_id"],
            "project_id": recalibration_project_id,
            "amount_usd": 3000,
            "status": "PAY_SUCCESS"
        }
    })
    .to_string();
    let colliding_binance_signature = test_hmac_sha512(
        b"binance-integration-secret",
        colliding_binance_event.as_bytes(),
    );
    let (collision_status, collision_result) = response_json(
        &router,
        Request::post("/webhooks/payments/binance")
            .header("content-type", "application/json")
            .header("binancepay-signature", colliding_binance_signature)
            .body(Body::from(colliding_binance_event))
            .unwrap(),
    )
    .await;
    assert_eq!(collision_status, axum::http::StatusCode::OK);
    assert_eq!(collision_result["data"]["id"], binance_payment_id);
    assert_eq!(collision_result["data"]["method"], "binance_pay");
    assert_eq!(collision_result["data"]["status"], "confirmed");
    assert_eq!(collision_result["duplicate"], false);
    let older_qr_event = json!({
        "transaction_id": "openbcb-integration-transaction-older",
        "project_id": recalibration_project_id,
        "provider_checkout_id": qr_payment["data"]["provider_data"]["provider_checkout_id"],
        "event": "completed",
        "amount_usd": 3000,
        "amount_local": qr_payment["data"]["payment"]["amount_local"],
        "exchange_rate": qr_payment["data"]["payment"]["exchange_rate_used"]
    })
    .to_string();
    let older_qr_signature =
        test_hmac_sha256(b"openbcb-integration-secret", older_qr_event.as_bytes());
    let (older_status, older_qr_webhook) = response_json(
        &router,
        Request::post("/webhooks/payments/openbcb")
            .header("content-type", "application/json")
            .header("x-openbcb-signature", &older_qr_signature)
            .body(Body::from(older_qr_event))
            .unwrap(),
    )
    .await;
    assert_eq!(older_status, axum::http::StatusCode::OK);
    assert_eq!(
        older_qr_webhook["data"]["id"],
        qr_payment["data"]["payment"]["id"]
    );
    let binance_event = json!({
        "bizData": {
            "prepayId": "binance-integration-transaction",
            "project_id": recalibration_project_id,
            "amount_usd": 3000,
            "status": "PAY_FAIL"
        }
    })
    .to_string();
    let binance_signature =
        test_hmac_sha512(b"binance-integration-secret", binance_event.as_bytes());
    let (status, rejected_binance_webhook) = response_json(
        &router,
        Request::post("/webhooks/payments/binance")
            .header("content-type", "application/json")
            .header("binancepay-signature", &binance_signature)
            .body(Body::from(binance_event))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert!(rejected_binance_webhook["errors"].is_array());
    let paypal_event = json!({
        "event_type": "PAYMENT.CAPTURE.DENIED",
        "resource": {
            "id": "paypal-integration-transaction",
            "project_id": recalibration_project_id,
            "amount": {"value": "3000.00"}
        }
    })
    .to_string();
    let (status, rejected_paypal_webhook) = response_json(
        &router,
        Request::post("/webhooks/payments/paypal")
            .header("content-type", "application/json")
            .body(Body::from(paypal_event))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    assert!(rejected_paypal_webhook["errors"].is_array());
    let (status, empty_maintenance_plans) = response_json(
        &router,
        Request::get("/api/v1/maintenance/plans")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        empty_maintenance_plans["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (status, maintenance_plan) = response_json(
        &router,
        Request::post("/api/v1/admin/maintenance/plans")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "name": "Care plan",
                    "description": "Monthly site maintenance",
                    "monthly_price_usd": 40,
                    "annual_price_usd": 400,
                    "included_hours_month": 3,
                    "response_time_hours": 24
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(maintenance_plan["data"]["monthly_price_usd"], 40.0);
    let maintenance_plan_id = maintenance_plan["data"]["id"].as_i64().unwrap();
    let (status, public_maintenance_plans) = response_json(
        &router,
        Request::get("/api/v1/maintenance/plans")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        public_maintenance_plans["data"].as_array().unwrap().len(),
        1
    );
    let (status, subscription) = response_json(
        &router,
        Request::post("/api/v1/maintenance/subscribe")
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({"plan_id": maintenance_plan_id, "billing_cycle": "monthly"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(subscription["data"]["status"], "active");
    assert_eq!(subscription["data"]["billing_cycle"], "monthly");
    let subscription_id = subscription["data"]["id"].as_i64().unwrap();
    let (status, paused_subscription) = response_json(
        &router,
        Request::patch(format!("/api/v1/maintenance/{subscription_id}/pause"))
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(paused_subscription["data"]["status"], "paused");
    let (status, cancelled_subscription) = response_json(
        &router,
        Request::patch(format!("/api/v1/maintenance/{subscription_id}/cancel"))
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(cancelled_subscription["data"]["status"], "cancelled");
    let (status, deactivated_plan) = response_json(
        &router,
        Request::delete(format!(
            "/api/v1/admin/maintenance/plans/{maintenance_plan_id}"
        ))
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(deactivated_plan["data"]["active"], false);
    let (status, no_active_maintenance_plans) = response_json(
        &router,
        Request::get("/api/v1/maintenance/plans")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        no_active_maintenance_plans["data"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (status, empty_cv) = response_json(
        &router,
        Request::get("/api/v1/cv").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(empty_cv["data"].is_null());
    let missing_cv_download = router
        .clone()
        .oneshot(
            Request::get("/api/v1/cv/download")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        missing_cv_download.status(),
        axum::http::StatusCode::NOT_FOUND
    );
    let (boundary, upload_body) = multipart_upload(
        "portfolio-cv.pdf",
        "application/pdf",
        b"%PDF-1.7\nA public CV test fixture.\n",
    );
    let response = router
        .clone()
        .oneshot(
            Request::post("/api/v1/admin/cv")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("cookie", &admin_cookie)
                .header("x-xsrf-token", &admin_csrf)
                .body(Body::from(upload_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), axum::http::StatusCode::CREATED);
    let upload_response = serde_json::from_slice::<Value>(
        &http_body_util::BodyExt::collect(response.into_body())
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(upload_response["data"]["file_name"], "portfolio-cv.pdf");
    let cv_media_id = upload_response["data"]["id"].as_i64().unwrap();
    let private_cv_media = router
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/media/{cv_media_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(private_cv_media.status(), axum::http::StatusCode::NOT_FOUND);
    let (status, cv_metadata) = response_json(
        &router,
        Request::get("/api/v1/cv").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(cv_metadata["data"]["size_bytes"], 35);
    let downloaded_cv = router
        .clone()
        .oneshot(
            Request::get("/api/v1/cv/download")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(downloaded_cv.status(), axum::http::StatusCode::OK);
    assert_eq!(downloaded_cv.headers()["content-type"], "application/pdf");
    let downloaded_bytes = http_body_util::BodyExt::collect(downloaded_cv.into_body())
        .await
        .unwrap()
        .to_bytes();
    assert!(downloaded_bytes.starts_with(b"%PDF-1.7"));
    let (boundary, replacement_body) = multipart_upload(
        "updated-cv.pdf",
        "application/pdf",
        b"%PDF-2.0\nReplacement CV fixture.\n",
    );
    let replacement = router
        .clone()
        .oneshot(
            Request::post("/api/v1/admin/cv")
                .header(
                    "content-type",
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .header("cookie", &admin_cookie)
                .header("x-xsrf-token", &admin_csrf)
                .body(Body::from(replacement_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.status(), axum::http::StatusCode::CREATED);
    let (status, replacement_metadata) = response_json(
        &router,
        Request::get("/api/v1/cv").body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(replacement_metadata["data"]["file_name"], "updated-cv.pdf");
    let active_cv_rows: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM media WHERE model_type = 'App\\Models\\Cv' \
         AND model_id = 1 AND collection_name = 'cv'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(active_cv_rows, 1);
    let (status, private_settings) = response_json(
        &router,
        Request::get("/api/v1/admin/settings")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        private_settings["data"]["bank_account_number"],
        "private-account"
    );
    let (status, updated_settings) = response_json(
        &router,
        Request::patch("/api/v1/admin/settings")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "contact_email": "new@example.test",
                    "site_name": "Portfolio SaaS"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        updated_settings["data"]["contact_email"],
        "new@example.test"
    );
    assert_eq!(updated_settings["data"]["site_name"], "Portfolio SaaS");
    let (status, created_category) = response_json(
        &router,
        Request::post("/api/v1/admin/quotes/categories")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"name":"AI Solutions","slug":"ai-solutions","sort_order":5,"active":true})
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let category_id = created_category["data"]["id"].as_i64().unwrap();
    let (status, updated_category) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/quotes/categories/{category_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"active":false,"name":"AI Engineering"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(updated_category["data"]["name"], "AI Engineering");
    let (status, created_product_type) = response_json(
        &router,
        Request::post("/api/v1/admin/quotes/product-types")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"service_category_id":category_id,"name":"AI Portal","slug":"ai-portal","base_price_usd":1500.50,"base_days_min":8,"base_days_max":12,"sort_order":1,"active":true}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let product_type_id = created_product_type["data"]["id"].as_i64().unwrap();
    let (status, updated_product_type) = response_json(
        &router,
        Request::patch(format!(
            "/api/v1/admin/quotes/product-types/{product_type_id}"
        ))
        .header("content-type", "application/json")
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::from(
            json!({"base_days_min":10,"base_days_max":14}).to_string(),
        ))
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(updated_product_type["data"]["base_days_min"], 10);
    let (status, created_group) = response_json(
        &router,
        Request::post("/api/v1/admin/quotes/modifier-groups")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"product_type_id":product_type_id,"name":"AI integrations","allows_multiple":true,"sort_order":1}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let group_id = created_group["data"]["id"].as_i64().unwrap();
    let (status, unbound_group) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/quotes/modifier-groups/{group_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(json!({"product_type_id":null}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(unbound_group["data"]["product_type_id"].is_null());
    let (status, created_modifier) = response_json(
        &router,
        Request::post("/api/v1/admin/quotes/modifiers")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"modifier_group_id":group_id,"name":"Vector search","price_impact_usd":200.00,"time_impact_days":3,"impact_type":"additive","sort_order":1,"active":true}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let modifier_id = created_modifier["data"]["id"].as_i64().unwrap();
    let (status, updated_modifier) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/quotes/modifiers/{modifier_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"price_impact_usd":250.00,"time_impact_days":4,"reason":"Market adjustment"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(updated_modifier["data"]["price_impact_usd"], 250.0);
    let history_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM price_change_history WHERE changeable_type = 'App\\Models\\Modifier' \
         AND changeable_id = $1 AND admin_id = $2 AND reason = 'Market adjustment'",
    )
    .bind(modifier_id)
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(history_count, 2);
    let (status, admin_links) = response_json(
        &router,
        Request::get("/api/v1/admin/profile-links")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(admin_links["data"].as_array().unwrap().len(), 2);
    let (status, admin_blog_posts) = response_json(
        &router,
        Request::get("/api/v1/admin/blog/posts?locale=en&per_page=10")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(admin_blog_posts["meta"]["total"], 1);
    assert_eq!(admin_blog_posts["data"][0]["author"]["name"], "Legacy User");
    let (status, admin_portfolio) = response_json(
        &router,
        Request::get("/api/v1/admin/portfolio?locale=en")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(admin_portfolio["data"].as_array().unwrap().len(), 1);
    assert_eq!(admin_portfolio["data"][0]["id"], portfolio_project_id);
    let (status, created_project) = response_json(
        &router,
        Request::post("/api/v1/admin/portfolio")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "slug": "admin-created-project",
                    "technologies": ["Rust", "Axum"],
                    "demo_url": "https://example.test/demo",
                    "repo_url": "https://github.com/example/project",
                    "is_this_platform": false,
                    "sort_order": 2,
                    "translations": [{
                        "locale": "en",
                        "title": "Admin Project",
                        "description": "Created through the admin API.",
                        "key_result": "Faster delivery"
                    }]
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(created_project["data"]["technologies"][0], "Rust");
    let created_project_id = created_project["data"]["id"].as_i64().unwrap();
    let (status, patched_project) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/portfolio/{created_project_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "technologies": ["Rust", "PostgreSQL"],
                    "translations": [{
                        "locale": "en",
                        "title": "Updated Admin Project",
                        "description": "Updated from the admin API."
                    }]
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(patched_project["data"]["technologies"][1], "PostgreSQL");
    assert_eq!(
        patched_project["data"]["translations"][0]["title"],
        "Updated Admin Project"
    );
    let (status, deleted_project) = response_json(
        &router,
        Request::delete(format!("/api/v1/admin/portfolio/{created_project_id}"))
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    assert!(deleted_project.is_null());
    let (status, deleted_project_admin) = response_json(
        &router,
        Request::get(format!("/api/v1/admin/portfolio/{created_project_id}"))
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(deleted_project_admin["data"]["deleted_at"].is_string());
    let (status, created_post) = response_json(
        &router,
        Request::post("/api/v1/admin/blog/posts")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "slug": "admin-created-post",
                    "pillar": "tutorial",
                    "status": "draft",
                    "translations": [{
                        "locale": "en",
                        "title": "Admin created",
                        "summary": "Draft summary",
                        "content": "Draft content"
                    }]
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(created_post["data"]["slug"], "admin-created-post");
    assert_eq!(created_post["data"]["author"]["id"], admin_id);
    let created_post_id = created_post["data"]["id"].as_i64().unwrap();
    let (status, patched_post) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/blog/posts/{created_post_id}"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({
                    "status": "published",
                    "translations": [{
                        "locale": "en",
                        "title": "Edited title",
                        "summary": "Edited summary",
                        "content": "Edited content"
                    }]
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(patched_post["data"]["status"], "published");
    assert_eq!(
        patched_post["data"]["translations"][0]["title"],
        "Edited title"
    );
    let (status, deleted_post) = response_json(
        &router,
        Request::delete(format!("/api/v1/admin/blog/posts/{created_post_id}"))
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NO_CONTENT);
    assert!(deleted_post.is_null());
    let (status, soft_deleted_post) = response_json(
        &router,
        Request::get(format!("/api/v1/admin/blog/posts/{created_post_id}"))
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(soft_deleted_post["data"]["deleted_at"].is_string());
    let (status, admin_queue) = response_json(
        &router,
        Request::get("/api/v1/admin/testimonials?status=pending")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(admin_queue["data"].as_array().unwrap().len(), 1);
    let (status, admin_comment_queue) = response_json(
        &router,
        Request::get("/api/v1/admin/blog/comments?status=pending")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(admin_comment_queue["data"].as_array().unwrap().len(), 1);
    let comment_id = submitted_comment["data"]["id"].as_i64().unwrap();
    let (status, moderated_comment) = response_json(
        &router,
        Request::patch(format!("/api/v1/admin/blog/comments/{comment_id}/moderate"))
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(json!({"status": "approved"}).to_string()))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(moderated_comment["data"]["status"], "approved");
    let (status, updated_post) = response_json(
        &router,
        Request::get("/api/v1/blog/posts/welcome-to-the-portfolio?locale=en")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        updated_post["data"]["comments"].as_array().unwrap().len(),
        1
    );
    let testimonial_id = submitted_testimonial["data"]["id"].as_i64().unwrap();
    let (status, approved_testimonial) = response_json(
        &router,
        Request::patch(format!(
            "/api/v1/admin/testimonials/{testimonial_id}/approve"
        ))
        .header("cookie", &admin_cookie)
        .header("x-xsrf-token", &admin_csrf)
        .body(Body::empty())
        .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(approved_testimonial["data"]["status"], "approved");
    let (status, public_testimonials) = response_json(
        &router,
        Request::get("/api/v1/testimonials")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_testimonials["data"].as_array().unwrap().len(), 1);
    let (status, patched_links) = response_json(
        &router,
        Request::patch("/api/v1/admin/profile-links")
            .header("content-type", "application/json")
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .body(Body::from(
                json!({"links": [
                    {"id": 1, "url": "https://github.com/new", "visible": false, "sort_order": 2},
                    {"id": 2, "url": "https://linkedin.com/in/new", "visible": true, "sort_order": 1}
                ]})
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(patched_links["data"][0]["key"], "linkedin");
    let (status, public_links) = response_json(
        &router,
        Request::get("/api/v1/profile-links")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(public_links["data"].as_array().unwrap().len(), 1);
    assert_eq!(public_links["data"][0]["key"], "linkedin");
    let (status, delete_result, deletion_cookies) = response_json_and_headers(
        &router,
        Request::delete("/api/v1/account")
            .header("content-type", "application/json")
            .header(
                "cookie",
                format!("portfolio_session={legacy_session}; XSRF-TOKEN={legacy_csrf}"),
            )
            .header("x-xsrf-token", &legacy_csrf)
            .body(Body::from(
                json!({"exit_survey_reason":"Project completed"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(
        delete_result["data"]["message"],
        "Account scheduled for deletion"
    );
    assert!(
        deletion_cookies
            .iter()
            .any(|cookie| cookie.starts_with("portfolio_session=;"))
    );
    let (status, deleted_user) = response_json(
        &router,
        Request::get("/api/v1/auth/user")
            .header("cookie", format!("portfolio_session={legacy_session}"))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
    assert!(deleted_user["errors"].is_array());
    let (deleted_at, exit_reason): (Option<chrono::NaiveDateTime>, Option<String>) =
        sqlx::query_as("SELECT deleted_at, exit_survey_reason FROM users WHERE id = $1")
            .bind(legacy_user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(deleted_at.is_some());
    assert_eq!(exit_reason.as_deref(), Some("Project completed"));
    for attempt in 0..5 {
        let (status, invalid) = response_json(
            &router,
            Request::post("/api/v1/auth/login")
                .header("content-type", "application/json")
                .header("x-test-peer", format!("{login_rate_ip}:4000"))
                .header("x-real-ip", format!("203.0.113.{attempt}"))
                .header("x-forwarded-for", format!("203.0.113.{attempt}"))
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
            .header("x-test-peer", format!("{login_rate_ip}:4000"))
            .header("x-real-ip", "203.0.113.250")
            .header("x-forwarded-for", "203.0.113.250")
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
                .header("x-test-peer", format!("{quote_rate_ip}:4000"))
                .header("x-real-ip", format!("198.51.100.{index}"))
                .header("x-forwarded-for", format!("203.0.113.{index}"))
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
            .header("x-test-peer", format!("{quote_rate_ip}:4000"))
            .header("x-real-ip", "198.51.100.250")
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

    sqlx::query(
        "INSERT INTO settings (key, value) VALUES ('account_retention_days', '60') \
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
    )
    .execute(&pool)
    .await
    .unwrap();
    let expired_user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, remember_token, two_factor_secret, \
         two_factor_enabled, deleted_at, exit_survey_reason) \
         VALUES ('Expired Account', 'expired@example.test', 'secret-hash', 'remember-me', \
         'two-factor-secret', TRUE, now() - INTERVAL '61 days', 'retain only during window') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let retained_user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (name, email, password, deleted_at) \
         VALUES ('Retained Account', 'retained@example.test', 'secret-hash', \
         now() - INTERVAL '59 days') RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO quotes (user_id, product_type_id, estimated_price_min, estimated_price_max, \
         estimated_days_min, estimated_days_max, status, locale) \
         VALUES ($1, $2, 300, 400, 5, 8, 'saved', 'en')",
    )
    .bind(expired_user_id)
    .bind(product_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO browser_sessions (token_hash, csrf_hash, user_id, expires_at) \
         VALUES ($1, $2, $3, now() + INTERVAL '1 day')",
    )
    .bind(vec![71_u8; 32])
    .bind(vec![72_u8; 32])
    .bind(expired_user_id)
    .execute(&pool)
    .await
    .unwrap();
    let anonymized_count = anonymize_expired_accounts(&pool).await.unwrap();
    assert_eq!(anonymized_count, 1);
    let expired_user: AnonymizedAccount = sqlx::query_as(
        "SELECT name, email, password, remember_token, two_factor_secret, \
             two_factor_enabled, exit_survey_reason, anonymized_at FROM users WHERE id = $1",
    )
    .bind(expired_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        expired_user.name,
        format!("Deleted User #{expired_user_id}")
    );
    assert_eq!(
        expired_user.email,
        format!("deleted-{expired_user_id}@anonymous")
    );
    assert!(expired_user.password.is_none());
    assert!(expired_user.remember_token.is_none());
    assert!(expired_user.two_factor_secret.is_none());
    assert!(!expired_user.two_factor_enabled);
    assert!(expired_user.exit_survey_reason.is_none());
    assert!(expired_user.anonymized_at.is_some());
    let retained_anonymized_at: Option<chrono::NaiveDateTime> =
        sqlx::query_scalar("SELECT anonymized_at FROM users WHERE id = $1")
            .bind(retained_user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(retained_anonymized_at.is_none());
    let retained_quote_owner: i64 = sqlx::query_scalar(
        "SELECT user_id FROM quotes WHERE user_id = $1 ORDER BY id DESC LIMIT 1",
    )
    .bind(expired_user_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retained_quote_owner, expired_user_id);
    let remaining_sessions: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM browser_sessions WHERE user_id = $1")
            .bind(expired_user_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(remaining_sessions, 0);

    let (_, _, quote_csrf_cookies) = response_json_and_headers(
        &router,
        Request::get("/sanctum/csrf-cookie")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    let quote_csrf = response_cookie(&quote_csrf_cookies, "XSRF-TOKEN");
    let (status, quote_client, quote_client_cookies) = response_json_and_headers(
        &router,
        Request::post("/api/v1/auth/register")
            .header("content-type", "application/json")
            .header("cookie", format!("XSRF-TOKEN={quote_csrf}"))
            .header("x-xsrf-token", &quote_csrf)
            .body(Body::from(
                json!({
                    "name": "Saved Quote Client",
                    "email": "saved-quote-client@example.test",
                    "password": "Passw0rd!123",
                    "password_confirmation": "Passw0rd!123"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let quote_client_id = quote_client["data"]["user"]["id"].as_i64().unwrap();
    let quote_client_session = response_cookie(&quote_client_cookies, "portfolio_session");
    let quote_client_cookie =
        format!("portfolio_session={quote_client_session}; XSRF-TOKEN={quote_csrf}");

    let (status, _) = response_json(
        &router,
        Request::post("/api/v1/quotes/save")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"product_type_id": product_id, "locale": "en"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
    let (status, _) = response_json(
        &router,
        Request::post("/api/v1/quotes/save")
            .header("content-type", "application/json")
            .header("cookie", &quote_client_cookie)
            .body(Body::from(
                json!({"product_type_id": product_id, "locale": "en"}).to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
    let (status, _) = response_json(
        &router,
        Request::post("/api/v1/quotes/save")
            .header("content-type", "application/json")
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .body(Body::from(
                json!({
                    "product_type_id": product_id,
                    "modifier_ids": [full_stack_id],
                    "locale": "fr"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    let (status, forged_quote) = response_json(
        &router,
        Request::post("/api/v1/quotes/save")
            .header("content-type", "application/json")
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .body(Body::from(
                json!({
                    "product_type_id": product_id,
                    "modifier_ids": [full_stack_id],
                    "locale": "es",
                    "estimated_price_min": 1,
                    "user_id": admin_id,
                    "is_test": true
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(forged_quote["errors"].as_array().unwrap().len(), 1);
    let (status, saved_quote) = response_json(
        &router,
        Request::post("/api/v1/quotes/save")
            .header("content-type", "application/json")
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .body(Body::from(
                json!({
                    "product_type_id": product_id,
                    "modifier_ids": [full_stack_id],
                    "locale": "es"
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::CREATED);
    let saved_quote_id = saved_quote["data"]["id"].as_i64().unwrap();
    assert_eq!(saved_quote["data"]["user_id"], quote_client_id);
    assert_eq!(saved_quote["data"]["status"], "saved");
    assert_eq!(saved_quote["data"]["is_test"], false);
    assert_eq!(saved_quote["data"]["estimated_price_min"], "850.00");
    assert_eq!(saved_quote["data"]["estimated_price_max"], "977.50");
    assert_eq!(
        saved_quote["data"]["quote_snapshot"]["product_type_name"],
        "Landing page"
    );
    assert_eq!(
        saved_quote["data"]["quote_snapshot"]["modifiers"][0],
        "Full stack"
    );
    let stored_modifiers: Vec<i64> =
        sqlx::query_scalar("SELECT modifier_id FROM quote_modifiers WHERE quote_id = $1")
            .bind(saved_quote_id)
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(stored_modifiers, vec![full_stack_id]);

    let (status, own_quotes) = response_json(
        &router,
        Request::get("/api/v1/quotes/mine")
            .header("cookie", &quote_client_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(own_quotes["meta"]["total"], 1);
    assert_eq!(own_quotes["data"][0]["id"], saved_quote_id);
    let (status, admin_quotes) = response_json(
        &router,
        Request::get("/api/v1/quotes/mine")
            .header("cookie", &admin_cookie)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert!(
        admin_quotes["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|quote| {
                quote["user_id"].as_i64() == Some(admin_id)
                    && quote["id"].as_i64() != Some(saved_quote_id)
            })
    );
    let (status, _) = response_json(
        &router,
        Request::post(format!("/api/v1/quotes/{saved_quote_id}/send-as-lead"))
            .header("cookie", &admin_cookie)
            .header("x-xsrf-token", &admin_csrf)
            .header("x-forwarded-for", "192.0.2.200")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE type = 'App\\Notifications\\QuoteLeadReceived' \
         AND notifiable_id = $1",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(notification_count, 0);

    let lead_ip = format!("quote-lead-integration-{run_id}");
    let (status, sent_quote) = response_json(
        &router,
        Request::post(format!("/api/v1/quotes/{saved_quote_id}/send-as-lead"))
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .header("x-forwarded-for", &lead_ip)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    assert_eq!(sent_quote["data"]["status"], "sent_as_lead");
    let (status, _) = response_json(
        &router,
        Request::post(format!("/api/v1/quotes/{saved_quote_id}/send-as-lead"))
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .header("x-forwarded-for", &lead_ip)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE type = 'App\\Notifications\\QuoteLeadReceived' \
         AND notifiable_id = $1",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(notification_count, 1);
    let notification_payload: String = sqlx::query_scalar(
        "SELECT data FROM notifications WHERE type = 'App\\Notifications\\QuoteLeadReceived' \
         AND notifiable_id = $1 ORDER BY created_at DESC LIMIT 1",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let notification_payload: Value = serde_json::from_str(&notification_payload).unwrap();
    assert_eq!(notification_payload["quote_id"], saved_quote_id);
    assert_eq!(notification_payload["is_test"], false);
    for attempt in 2..5 {
        let (status, _) = response_json(
            &router,
            Request::post(format!("/api/v1/quotes/{saved_quote_id}/send-as-lead"))
                .header("cookie", &quote_client_cookie)
                .header("x-xsrf-token", &quote_csrf)
                .header("x-forwarded-for", &lead_ip)
                .body(Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(
            status,
            axum::http::StatusCode::OK,
            "idempotent retry {attempt}"
        );
    }
    let (status, _) = response_json(
        &router,
        Request::post(format!("/api/v1/quotes/{saved_quote_id}/send-as-lead"))
            .header("cookie", &quote_client_cookie)
            .header("x-xsrf-token", &quote_csrf)
            .header("x-forwarded-for", &lead_ip)
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
    let notification_count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM notifications WHERE type = 'App\\Notifications\\QuoteLeadReceived' \
         AND notifiable_id = $1",
    )
    .bind(admin_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(notification_count, 1);

    sqlx::query("UPDATE product_types SET name = 'Changed after quote', base_price_usd = 9900 WHERE id = $1")
        .bind(product_id)
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE modifiers SET name = 'Changed modifier', price_impact_usd = 900 WHERE id = $1",
    )
    .bind(full_stack_id)
    .execute(&pool)
    .await
    .unwrap();
    let (status, quote_project_id): (axum::http::StatusCode, Value) = {
        let project_id: i64 = sqlx::query_scalar(
            "INSERT INTO projects (quote_id, user_id, status) VALUES ($1, $2, 'submitted') RETURNING id",
        )
        .bind(saved_quote_id)
        .bind(quote_client_id)
        .fetch_one(&pool)
        .await
        .unwrap();
        let (status, contract) = response_json(
            &router,
            Request::post("/api/v1/admin/contracts")
                .header("content-type", "application/json")
                .header("cookie", &admin_cookie)
                .header("x-xsrf-token", &admin_csrf)
                .body(Body::from(json!({"project_id": project_id}).to_string()))
                .unwrap(),
        )
        .await;
        (status, contract)
    };
    assert_eq!(status, axum::http::StatusCode::CREATED);
    assert_eq!(
        quote_project_id["data"]["quote_snapshot"]["product_type_name"],
        "Landing page"
    );
    assert_eq!(
        quote_project_id["data"]["quote_snapshot"]["price_usd"],
        977.5
    );
    assert_eq!(
        quote_project_id["data"]["quote_snapshot"]["modifiers"][0],
        "Full stack"
    );

    drop(router);
    pool.close().await;
}
