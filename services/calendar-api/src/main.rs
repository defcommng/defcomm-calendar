mod auth;
mod config;
mod errors;
mod identity;
mod mailer;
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
use sqlx::{Row, postgres::PgPoolOptions};
use std::{net::SocketAddr, time::Duration};
use tower_http::{cors::CorsLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};

#[derive(Clone)]
pub struct AppState {
    pub db: sqlx::PgPool,
    pub config: Config,
    pub http: reqwest::Client,
    pub identity: identity::IdentityClient,
    pub mailer: Option<mailer::Mailer>,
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
    // Log a safe database fingerprint so the Render SQL console can be compared
    // with the exact database used by this API process. Never log DATABASE_URL.
    let db_info = sqlx::query(
        "SELECT current_database() AS database_name, current_schema()::text AS schema_name",
    )
    .fetch_one(&db)
    .await?;
    let database_name: String = db_info.try_get("database_name")?;
    let schema_name: Option<String> = db_info.try_get("schema_name")?;
    tracing::info!(database = %database_name, schema = ?schema_name, "Connected to Calendar PostgreSQL database");

    // Apply the idempotent schema steps while holding the PostgreSQL migration lock.
    let worker_mode = std::env::args().any(|arg| arg == "--worker");
    if !worker_mode {
        // Apply every idempotent schema step under one PostgreSQL advisory lock.
        // The initial migration is deliberately safe to re-run on databases
        // created by the earlier direct-SQL startup path.
        let mut migration_tx = db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(731904221)")
            .execute(&mut *migration_tx)
            .await?;
        for (migration_name, migration) in [
            (
                "001_initial.sql",
                include_str!("../../../packages/database/migrations/001_initial.sql"),
            ),
            (
                "0002_defcomm_identity_meeting_email.sql",
                include_str!(
                    "../../../packages/database/migrations/0002_defcomm_identity_meeting_email.sql"
                ),
            ),
            (
                "0003_resend_webhook_delivery_tracking.sql",
                include_str!(
                    "../../../packages/database/migrations/0003_resend_webhook_delivery_tracking.sql"
                ),
            ),
            (
                "0004_email_delivery_uncertainty.sql",
                include_str!(
                    "../../../packages/database/migrations/0004_email_delivery_uncertainty.sql"
                ),
            ),
            (
                "0005_remove_local_auth_storage.sql",
                include_str!(
                    "../../../packages/database/migrations/0005_remove_local_auth_storage.sql"
                ),
            ),
            (
                "0006_invitations_responses.sql",
                include_str!(
                    "../../../packages/database/migrations/0006_invitations_responses.sql"
                ),
            ),
        ] {
            tracing::info!(migration = migration_name, "Applying database migration");
            if let Err(error) = sqlx::raw_sql(migration).execute(&mut *migration_tx).await {
                tracing::error!(migration = migration_name, error = %error, "Database migration failed; transaction will roll back and API startup will stop");
                return Err(Box::new(error));
            }
            tracing::info!(migration = migration_name, "Database migration applied");
        }
        migration_tx.commit().await?;
        tracing::info!(database = %database_name, "Calendar database migrations committed");
    }

    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let identity =
        identity::IdentityClient::new(&config.identity_base_url, &config.identity_profile_url)?;
    let mailer = mailer::Mailer::new(&config.mail, http.clone())?;
    let state = AppState {
        db,
        config: config.clone(),
        http,
        identity,
        mailer,
    };

    if worker_mode {
        tokio::join!(
            webhooks::run_worker(state.clone()),
            mailer::run_worker(state)
        );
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
        let mail_state = state.clone();
        tokio::spawn(async move {
            mailer::run_worker(mail_state).await;
        });
        tracing::warn!(
            "Background delivery workers are running in-process; use a dedicated worker in production"
        );
    }

    let app = Router::new()
        .route("/health", get(routes::health))
        .route("/health/ready", get(routes::readiness))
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
