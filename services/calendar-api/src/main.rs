mod auth;
mod config;
mod errors;
mod meet;
mod routes;
mod webhooks;

use axum::{
    Router,
    http::{HeaderValue, Method, header},
    middleware,
    routing::get,
};
use config::Config;
use sqlx::postgres::PgPoolOptions;
use std::{net::SocketAddr, time::Duration};
use tower_http::{cors::CorsLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../packages/database/migrations");

#[derive(Clone)]
pub struct AppState {
    pub db: sqlx::PgPool,
    pub config: Config,
    pub http: reqwest::Client,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            std::env::var("RUST_LOG")
                .unwrap_or_else(|_| "defcomm_calendar_api=info,tower_http=info".into()),
        )
        .init();

    let config = Config::from_env()?;
    let db = PgPoolOptions::new()
        .max_connections(
            std::env::var("DB_POOL_MAX")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(15)
                .clamp(2, 50),
        )
        .min_connections(2)
        .acquire_timeout(Duration::from_secs(10))
        .connect(&config.database_url)
        .await?;

    sqlx::query("SELECT 1").execute(&db).await?;
    // SQLx tracks applied migrations and serializes concurrent migration attempts.
    let worker_mode = std::env::args().any(|arg| arg == "--worker");
    if !worker_mode {
        MIGRATOR.run(&db).await?;
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let state = AppState {
        db,
        config: config.clone(),
        http,
    };

    if worker_mode {
        webhooks::run_worker(state).await;
        return Ok(());
    }

    let origins: Vec<HeaderValue> = config
        .web_origins
        .iter()
        .map(|origin| HeaderValue::from_str(origin))
        .collect::<Result<_, _>>()?;
    let cors = CorsLayer::new()
        .allow_origin(tower_http::cors::AllowOrigin::list(origins))
        .allow_credentials(true)
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE, header::ACCEPT]);

    // Render's free tier does not offer a free background-worker service. For
    // temporary smoke tests only, run the same worker loop inside the API process.
    // VPS deployments keep RUN_WEBHOOK_WORKER=false and run --worker separately.
    if !worker_mode
        && std::env::var("RUN_WEBHOOK_WORKER").is_ok_and(|value| value.eq_ignore_ascii_case("true"))
    {
        let worker_state = state.clone();
        tokio::spawn(async move {
            webhooks::run_worker(worker_state).await;
        });
        tracing::warn!("Webhook worker is running in-process; use a dedicated worker in production");
    }

    let app = Router::new()
        .route("/health", get(routes::health))
        .route("/v1", get(routes::api_info))
        .merge(routes::api_router())
        .fallback(routes::not_found)
        .with_state(state)
        .layer(RequestBodyLimitLayer::new(1_048_576))
        .layer(cors)
        .layer(middleware::from_fn_with_state(
            config.web_origins.clone(),
            routes::origin_guard,
        ))
        .layer(TraceLayer::new_for_http());

    let addr: SocketAddr = format!("{}:{}", config.host, config.port).parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!(address = %addr, "DefComm Calendar Rust API listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
