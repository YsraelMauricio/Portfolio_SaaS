use std::{env, net::SocketAddr, time::Duration};

use portfolio_saas::{
    AppState, anonymize_expired_accounts, build_router, refresh_dashboard_metrics,
};
use redis::Client as RedisClient;
use sqlx::postgres::PgPoolOptions;
use tokio::{signal, time::interval};
use tracing::info;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_target(false)
        .init();

    match env::args().nth(1).as_deref().unwrap_or("serve") {
        "serve" => serve().await?,
        "worker" => wait_for_shutdown("worker").await,
        "scheduler" => scheduler().await?,
        unknown => {
            return Err(format!(
                "unknown command `{unknown}`; expected serve, worker, or scheduler"
            )
            .into());
        }
    }
    Ok(())
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let bind: SocketAddr = env::var("APP_BIND")
        .unwrap_or_else(|_| "0.0.0.0:8000".to_owned())
        .parse()?;
    let database_url = database_url()?;
    let pool = PgPoolOptions::new()
        .max_connections(
            env::var("DB_MAX_CONNECTIONS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(15),
        )
        .acquire_timeout(Duration::from_secs(3))
        .connect(&database_url)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    let redis = RedisClient::open(redis_url()?)?
        .get_connection_manager()
        .await?;
    let frontend_url =
        env::var("FRONTEND_URL").unwrap_or_else(|_| "http://localhost:3000".to_owned());
    let state = AppState::new(pool, &frontend_url)?.with_rate_limiter(redis);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    info!(address = %bind, "Portfolio_SaaS API listening");
    axum::serve(
        listener,
        build_router(state).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    Ok(())
}

async fn wait_for_shutdown(process: &'static str) {
    info!(
        process,
        "process is ready; domain job handlers are not implemented yet"
    );
    let mut heartbeat = interval(Duration::from_secs(30));
    loop {
        tokio::select! {
            _ = heartbeat.tick() => info!(process, "process heartbeat"),
            _ = shutdown_signal() => break,
        }
    }
}

async fn scheduler() -> Result<(), Box<dyn std::error::Error>> {
    let pool = PgPoolOptions::new()
        .max_connections(3)
        .acquire_timeout(Duration::from_secs(3))
        .connect(&database_url()?)
        .await?;
    sqlx::migrate!().run(&pool).await?;
    if let Err(error) = refresh_dashboard_metrics(&pool).await {
        tracing::error!(%error, "initial dashboard metrics refresh failed");
    }
    if let Err(error) = anonymize_expired_accounts(&pool).await {
        tracing::error!(%error, "initial account anonymization failed");
    }
    info!("scheduler is refreshing dashboard metrics every minute");
    let mut refresh = interval(Duration::from_secs(60));
    let mut anonymize = interval(Duration::from_secs(24 * 60 * 60));
    let shutdown = shutdown_signal();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = refresh.tick() => {
                if let Err(error) = refresh_dashboard_metrics(&pool).await {
                    tracing::error!(%error, "dashboard metrics refresh failed");
                }
            }
            _ = anonymize.tick() => {
                match anonymize_expired_accounts(&pool).await {
                    Ok(count) if count > 0 => info!(count, "expired accounts anonymized"),
                    Ok(_) => {},
                    Err(error) => tracing::error!(%error, "account anonymization failed"),
                }
            }
            _ = &mut shutdown => break,
        }
    }
    Ok(())
}

fn database_url() -> Result<String, Box<dyn std::error::Error>> {
    if let Ok(url) = env::var("DATABASE_URL")
        && !url.is_empty()
    {
        return Ok(url);
    }
    let host = env::var("DB_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let port = env::var("DB_PORT").unwrap_or_else(|_| "5432".to_owned());
    let name = env::var("DB_DATABASE").unwrap_or_else(|_| "portfolio_saas".to_owned());
    let username = env::var("DB_USERNAME").unwrap_or_else(|_| "portfolio_saas".to_owned());
    let password = env::var("DB_PASSWORD").unwrap_or_default();
    let mut url = url::Url::parse(&format!("postgres://{host}:{port}/{name}"))?;
    url.set_username(&username)
        .map_err(|_| "invalid database username")?;
    url.set_password(Some(&password))
        .map_err(|_| "invalid database password")?;
    Ok(url.to_string())
}

fn redis_url() -> Result<String, Box<dyn std::error::Error>> {
    if let Ok(url) = env::var("REDIS_URL")
        && !url.is_empty()
    {
        return Ok(url);
    }
    let host = env::var("REDIS_HOST").unwrap_or_else(|_| "127.0.0.1".to_owned());
    let port = env::var("REDIS_PORT").unwrap_or_else(|_| "6379".to_owned());
    let password = env::var("REDIS_PASSWORD").unwrap_or_default();
    let mut url = url::Url::parse(&format!("redis://{host}:{port}/"))?;
    if !password.is_empty() {
        url.set_password(Some(&password))
            .map_err(|_| "invalid Redis password")?;
    }
    Ok(url.to_string())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut terminate) = signal::unix::signal(signal::unix::SignalKind::terminate()) {
            terminate.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = terminate => {} }
}
