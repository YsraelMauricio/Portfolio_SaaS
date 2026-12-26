mod admin_dashboard;
mod admin_quotes;
mod auth;
mod blog;
mod content;
mod contracts;
mod errors;
mod jobs;
mod maintenance;
mod media;
mod payments;
mod portfolio;
mod projects;
mod quotes;
mod settings;

use axum::{
    Json, Router,
    http::{HeaderName, Method, header},
    routing::get,
};
use redis::aio::ConnectionManager;
use serde_json::{Value, json};
use sqlx::PgPool;
use std::env;
use std::net::{IpAddr, SocketAddr};
use tower_http::{
    cors::{AllowHeaders, AllowMethods, AllowOrigin, CorsLayer},
    limit::RequestBodyLimitLayer,
    trace::TraceLayer,
};
use url::Url;

pub use admin_dashboard::refresh_dashboard_metrics;
pub use errors::ApiError;
pub use jobs::anonymize_expired_accounts;

#[derive(Clone)]
pub struct AppState {
    pub(crate) db: PgPool,
    pub(crate) frontend_origin: String,
    pub(crate) redis: Option<ConnectionManager>,
    pub(crate) payment_webhook_config: PaymentWebhookConfig,
}

#[derive(Clone, Default)]
pub struct PaymentWebhookConfig {
    pub openbcb_api_token: Option<String>,
    pub binance_pay_secret_key: Option<String>,
    pub paypal_webhook_id: Option<String>,
    pub paypal_client_secret: Option<String>,
    pub paypal_client_id: Option<String>,
}

impl PaymentWebhookConfig {
    fn from_environment() -> Self {
        let value = |name: &str| env::var(name).ok().filter(|value| !value.is_empty());
        Self {
            openbcb_api_token: value("OPENBCB_API_TOKEN"),
            binance_pay_secret_key: value("BINANCE_PAY_SECRET_KEY"),
            paypal_webhook_id: value("PAYPAL_WEBHOOK_ID"),
            paypal_client_secret: value("PAYPAL_CLIENT_SECRET"),
            paypal_client_id: value("PAYPAL_CLIENT_ID"),
        }
    }
}

impl AppState {
    pub fn new(db: PgPool, frontend_url: &str) -> Result<Self, url::ParseError> {
        let parsed = Url::parse(frontend_url)?;
        let host = parsed.host_str().unwrap_or_default();
        let origin = match parsed.port() {
            Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
            None => format!("{}://{host}", parsed.scheme()),
        };
        Ok(Self {
            db,
            frontend_origin: origin,
            redis: None,
            payment_webhook_config: PaymentWebhookConfig::from_environment(),
        })
    }

    pub fn with_rate_limiter(mut self, redis: ConnectionManager) -> Self {
        self.redis = Some(redis);
        self
    }

    pub fn with_payment_webhook_config(mut self, config: PaymentWebhookConfig) -> Self {
        self.payment_webhook_config = config;
        self
    }
}

pub fn build_router(state: AppState) -> Router {
    let origin = state
        .frontend_origin
        .parse()
        .expect("frontend origin was validated in AppState::new");
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::exact(origin))
        .allow_credentials(true)
        .allow_methods(AllowMethods::list([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ]))
        .allow_headers(AllowHeaders::list([
            header::ACCEPT,
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static("x-xsrf-token"),
        ]));

    Router::new()
        .route("/sanctum/csrf-cookie", get(auth::csrf_cookie))
        .nest(
            "/api/v1",
            Router::new()
                .route("/auth/register", axum::routing::post(auth::register))
                .route("/auth/login", axum::routing::post(auth::login))
                .route("/auth/logout", axum::routing::post(auth::logout))
                .route("/auth/user", get(auth::user))
                .route(
                    "/auth/2fa/enable",
                    axum::routing::post(auth::enable_two_factor),
                )
                .route(
                    "/auth/2fa/verify",
                    axum::routing::post(auth::verify_two_factor),
                )
                .route("/account", axum::routing::delete(auth::delete_account))
                .route("/account/export", get(auth::export_account))
                .route("/projects", get(projects::index))
                .route("/projects/{id}", get(projects::show))
                .route("/contracts/{id}", get(contracts::show))
                .route(
                    "/payments/initiate",
                    axum::routing::post(payments::initiate),
                )
                .route(
                    "/payments/{id}/proof",
                    axum::routing::get(payments::download_proof)
                        .post(payments::upload_proof)
                        .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024)),
                )
                .route("/maintenance/plans", get(maintenance::public_plans))
                .route(
                    "/maintenance/subscribe",
                    axum::routing::post(maintenance::subscribe),
                )
                .route(
                    "/maintenance/{id}/cancel",
                    axum::routing::patch(maintenance::cancel),
                )
                .route(
                    "/maintenance/{id}/pause",
                    axum::routing::patch(maintenance::pause),
                )
                .route("/profile-links", get(content::public_profile_links))
                .route("/settings/public", get(settings::public_settings))
                .route("/cv", get(media::cv_metadata))
                .route("/cv/download", get(media::cv_download))
                .route("/media/{id}", get(media::public_media))
                .route("/testimonials", get(content::public_testimonials))
                .route("/portfolio", get(portfolio::public_projects))
                .route("/portfolio/{slug}", get(portfolio::public_project))
                .route(
                    "/testimonials",
                    axum::routing::post(content::store_testimonial),
                )
                .route("/blog/posts", get(blog::public_posts))
                .route("/blog/posts/{slug}", get(blog::public_post))
                .route(
                    "/blog/posts/{id}/comments",
                    axum::routing::post(blog::store_comment),
                )
                .route("/quotes/categories", get(quotes::categories))
                .route("/quotes/product-types", get(quotes::product_types))
                .route("/quotes/modifiers", get(quotes::modifiers))
                .route("/quotes/calculate", axum::routing::post(quotes::calculate))
                .route("/quotes/save", axum::routing::post(quotes::save))
                .route("/quotes/mine", get(quotes::mine))
                .route(
                    "/quotes/{id}/send-as-lead",
                    axum::routing::post(quotes::send_as_lead),
                )
                .route(
                    "/quotes/next-available-start-date",
                    get(quotes::next_available_start_date),
                ),
        )
        .nest(
            "/api/v1/admin",
            Router::new()
                .route(
                    "/blog/posts",
                    get(blog::admin_posts).post(blog::create_admin_post),
                )
                .route(
                    "/blog/posts/{id}",
                    get(blog::admin_post)
                        .patch(blog::update_admin_post)
                        .delete(blog::delete_admin_post),
                )
                .route(
                    "/portfolio",
                    get(portfolio::admin_projects).post(portfolio::create_admin_project),
                )
                .route(
                    "/portfolio/{id}",
                    get(portfolio::admin_project)
                        .patch(portfolio::update_admin_project)
                        .delete(portfolio::delete_admin_project),
                )
                .route("/profile-links", get(content::admin_profile_links))
                .route(
                    "/settings",
                    get(settings::admin_settings).patch(settings::update_admin_settings),
                )
                .route(
                    "/quotes/categories",
                    get(admin_quotes::categories).post(admin_quotes::create_category),
                )
                .route(
                    "/quotes/categories/{id}",
                    axum::routing::patch(admin_quotes::update_category),
                )
                .route(
                    "/quotes/product-types",
                    get(admin_quotes::product_types).post(admin_quotes::create_product_type),
                )
                .route(
                    "/quotes/product-types/{id}",
                    axum::routing::patch(admin_quotes::update_product_type),
                )
                .route(
                    "/quotes/modifier-groups",
                    get(admin_quotes::modifier_groups).post(admin_quotes::create_modifier_group),
                )
                .route(
                    "/quotes/modifier-groups/{id}",
                    axum::routing::patch(admin_quotes::update_modifier_group),
                )
                .route(
                    "/quotes/modifiers",
                    get(admin_quotes::modifiers).post(admin_quotes::create_modifier),
                )
                .route(
                    "/quotes/modifiers/{id}",
                    axum::routing::patch(admin_quotes::update_modifier),
                )
                .route("/dashboard/metrics", get(admin_dashboard::metrics))
                .route("/projects/{id}", axum::routing::patch(projects::update))
                .route(
                    "/projects/{id}/milestones",
                    axum::routing::post(projects::create_milestone),
                )
                .route(
                    "/projects/{id}/pause-clock",
                    axum::routing::patch(projects::pause_clock),
                )
                .route("/contracts", axum::routing::post(contracts::create))
                .route(
                    "/contracts/{id}/cancel",
                    axum::routing::patch(contracts::cancel),
                )
                .route(
                    "/contracts/{id}/approve-send",
                    axum::routing::post(contracts::approve_send),
                )
                .route(
                    "/maintenance/plans",
                    get(maintenance::admin_plans).post(maintenance::create_plan),
                )
                .route(
                    "/maintenance/plans/{id}",
                    axum::routing::patch(maintenance::update_plan)
                        .delete(maintenance::deactivate_plan),
                )
                .route(
                    "/payments/{id}/confirm",
                    axum::routing::patch(payments::confirm),
                )
                .route(
                    "/dashboard/recalibration",
                    get(admin_dashboard::recalibration),
                )
                .route("/deleted-users", get(admin_dashboard::deleted_users))
                .route(
                    "/cv",
                    axum::routing::post(media::upload_cv)
                        .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024)),
                )
                .route(
                    "/profile-links",
                    axum::routing::patch(content::update_profile_links),
                )
                .route("/testimonials", get(content::admin_testimonials))
                .route("/blog/comments", get(blog::admin_comments))
                .route(
                    "/blog/comments/{id}/moderate",
                    axum::routing::patch(blog::moderate_comment),
                )
                .route(
                    "/testimonials/{id}/approve",
                    axum::routing::patch(content::approve_testimonial),
                )
                .route(
                    "/testimonials/{id}/reject",
                    axum::routing::patch(content::reject_testimonial),
                ),
        )
        .route(
            "/webhooks/payments/paypal",
            axum::routing::post(payments::paypal_webhook),
        )
        .route(
            "/webhooks/payments/binance",
            axum::routing::post(payments::binance_webhook),
        )
        .route(
            "/webhooks/payments/openbcb",
            axum::routing::post(payments::openbcb_webhook),
        )
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .layer(RequestBodyLimitLayer::new(12 * 1024 * 1024))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

/// The only client address accepted by request limiters is the value Nginx
/// overwrites at the ingress boundary. The backend is not published directly;
/// `X-Forwarded-For` is intentionally ignored because clients can supply it.
pub(crate) fn trusted_client_ip(headers: &axum::http::HeaderMap, peer: SocketAddr) -> String {
    let trusted_proxy = env::var("TRUSTED_PROXY_IP")
        .ok()
        .and_then(|value| value.parse::<IpAddr>().ok());
    client_ip_for_peer(headers, peer, trusted_proxy)
}

fn client_ip_for_peer(
    headers: &axum::http::HeaderMap,
    peer: SocketAddr,
    trusted_proxy: Option<IpAddr>,
) -> String {
    if trusted_proxy != Some(peer.ip()) {
        return peer.ip().to_string();
    }
    headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<IpAddr>().ok())
        .map(|address| address.to_string())
        .unwrap_or_else(|| peer.ip().to_string())
}

#[cfg(test)]
mod request_security_tests {
    use super::client_ip_for_peer;
    use axum::http::{HeaderMap, HeaderValue};
    use std::net::{IpAddr, SocketAddr};

    fn peer() -> SocketAddr {
        "198.51.100.12:443".parse().unwrap()
    }

    #[test]
    fn request_limit_identity_ignores_spoofable_forwarded_for() {
        let mut first = HeaderMap::new();
        first.insert("x-real-ip", HeaderValue::from_static("203.0.113.1"));
        first.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.1"));
        let mut second = HeaderMap::new();
        second.insert("x-real-ip", HeaderValue::from_static("203.0.113.2"));
        second.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.2"));

        assert_eq!(client_ip_for_peer(&first, peer(), None), "198.51.100.12");
        assert_eq!(
            client_ip_for_peer(&first, peer(), None),
            client_ip_for_peer(&second, peer(), None)
        );
        let proxy: SocketAddr = "10.0.0.2:80".parse().unwrap();
        assert_eq!(
            client_ip_for_peer(&first, proxy, Some(IpAddr::from([10, 0, 0, 2]))),
            "203.0.113.1"
        );
    }

    #[test]
    fn untrusted_forwarding_headers_cannot_override_socket_peer() {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_static("203.0.113.1"));
        let peer = peer();
        assert_eq!(client_ip_for_peer(&headers, peer, None), "198.51.100.12");
        headers.insert("x-real-ip", HeaderValue::from_static("not-an-ip"));
        assert_eq!(client_ip_for_peer(&headers, peer, None), "198.51.100.12");
    }
}

async fn live() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn ready(
    axum::extract::State(state): axum::extract::State<AppState>,
) -> Result<Json<Value>, ApiError> {
    sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&state.db)
        .await
        .map_err(|_| ApiError::Unavailable("database is not ready"))?;
    Ok(Json(json!({"status": "ready"})))
}

#[cfg(test)]
mod tests {
    use axum::{body::Body, http::Request};
    use http_body_util::BodyExt;
    use sqlx::postgres::PgPoolOptions;
    use tower::ServiceExt;

    use super::{AppState, build_router};

    fn app() -> axum::Router {
        let pool = PgPoolOptions::new()
            .connect_lazy("postgres://test:test@127.0.0.1:1/test")
            .expect("valid lazy PostgreSQL URL");
        build_router(AppState::new(pool, "http://localhost:3000").unwrap())
    }

    #[tokio::test]
    async fn liveness_does_not_depend_on_database_availability() {
        let response = app()
            .oneshot(Request::get("/health/live").body(Body::empty()).unwrap())
            .await
            .unwrap();

        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, r#"{"status":"ok"}"#);
    }

    #[tokio::test]
    async fn cors_allows_only_the_configured_frontend_origin() {
        let response = app()
            .oneshot(
                Request::get("/health/live")
                    .header("origin", "http://localhost:3000")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), axum::http::StatusCode::OK);
        assert_eq!(
            response
                .headers()
                .get("access-control-allow-origin")
                .unwrap(),
            "http://localhost:3000"
        );
    }
}
