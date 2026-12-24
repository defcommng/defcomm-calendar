use crate::{
    AppState,
    auth::{self, AuthKind, Identity},
    errors::{ApiError, envelope},
    mailer, meet, webhooks,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, NaiveTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{Row, types::Json as SqlJson};
use uuid::Uuid;

pub async fn origin_guard(
    State(allowed_origins): State<Vec<String>>,
    request: Request,
    next: Next,
) -> Response {
    let method = request.method();
    let changes_state = method == Method::POST
        || method == Method::PUT
        || method == Method::PATCH
        || method == Method::DELETE;
    if changes_state {
        let origin = request
            .headers()
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok());
        if let Some(origin) = origin {
            if !allowed_origins.iter().any(|allowed| allowed == origin) {
                return ApiError::forbidden("Request origin is not allowed").into_response();
            }
        } else if request.headers().contains_key(header::COOKIE) {
            return ApiError::forbidden(
                "Browser session mutations require an allowed Origin header",
            )
            .into_response();
        }
    }
    next.run(request).await
}

pub async fn not_found() -> Response {
    ApiError::not_found("The requested API route was not found", "NOT_FOUND").into_response()
}

pub async fn health(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok(Json(
        json!({"status":"ok","service":"defcomm-calendar-api","runtime":"rust","timestamp":Utc::now()}),
    ))
}

/// Readiness endpoint used by deployment automation. It checks the same
/// PostgreSQL pool used by application requests and verifies the invitation
/// migration objects required by the deployed web application.
pub async fn health_ready(State(state): State<AppState>) -> Response {
    let checks = sqlx::query_as::<_, (bool, bool, bool)>(
        r#"
        SELECT
            to_regclass('public.calendar_invitations') IS NOT NULL,
            EXISTS (
                SELECT 1
                FROM information_schema.columns
                WHERE table_schema = 'public'
                  AND table_name = 'event_attendees'
                  AND column_name = 'responded_at'
            ),
            EXISTS (
                SELECT 1
                FROM pg_constraint
                WHERE conrelid = to_regclass('public.email_outbox')
                  AND conname = 'email_outbox_template_key_check'
                  AND pg_get_constraintdef(oid) ILIKE '%calendar_invitation%'
            )
        "#,
    )
    .fetch_one(&state.db)
    .await;

    match checks {
        Ok((has_calendar_invitations, has_responded_at, allows_calendar_invitation_email)) => {
            let ready =
                has_calendar_invitations && has_responded_at && allows_calendar_invitation_email;
            let status = if ready {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            (
                status,
                Json(json!({
                    "status": if ready { "ready" } else { "not_ready" },
                    "service": "defcomm-calendar-api",
                    "runtime": "rust",
                    "checks": {
                        "database_connected": true,
                        "calendar_invitations_table": has_calendar_invitations,
                        "event_attendees_responded_at": has_responded_at,
                        "email_outbox_calendar_invitation_template": allows_calendar_invitation_email
                    },
                    "timestamp": Utc::now()
                })),
            )
                .into_response()
        }
        Err(error) => {
            tracing::error!(error = %error, "API readiness database check failed");
            (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "status": "not_ready",
                    "service": "defcomm-calendar-api",
                    "runtime": "rust",
                    "checks": { "database_connected": false },
                    "timestamp": Utc::now()
                })),
            )
                .into_response()
        }
    }
}
pub async fn api_info(State(state): State<AppState>) -> Json<Value> {
    let origin = state
        .config
        .web_origins
        .first()
        .map(String::as_str)
        .unwrap_or("http://localhost:3000");
    Json(
        json!({"name":"DefComm Calendar API","version":"v1","runtime":"Rust","documentation":format!("{origin}/developers"),"openapi":format!("{origin}/openapi.yaml")}),
    )
}

pub fn api_router() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/register", post(register))
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/auth/me", get(me))
        .route("/v1/calendars", get(list_calendars).post(create_calendar))
        .route(
            "/v1/calendars/{id}",
            get(get_calendar)
                .patch(update_calendar)
                .delete(delete_calendar),
        )
        .route(
            "/v1/calendars/{id}/members",
            get(list_members).post(add_member),
        )
        .route(
            "/v1/calendars/{id}/members/{user_id}",
            axum::routing::delete(remove_member),
        )
        .route("/v1/invitations", get(list_invitations))
        .route(
            "/v1/calendar-invitations/{id}/respond",
            post(respond_calendar_invitation),
        )
        .route("/v1/events/{id}/response", post(respond_event_invitation))
        .route("/v1/events/{id}/ics", get(download_event_ics))
        .route(
            "/v1/calendars/{id}/availability-rules",
            get(get_availability_rules).put(put_availability_rules),
        )
        .route("/v1/events", get(list_events).post(create_event))
        .route(
            "/v1/events/{id}",
            get(get_event).patch(update_event).delete(delete_event),
        )
        .route(
            "/v1/events/{id}/meeting/reconcile",
            post(reconcile_event_meeting),
        )
        .route("/v1/public/calendars/{id}", get(get_public_calendar))
        .route("/v1/public/calendars/{id}/events", get(list_public_events))
        .route("/v1/freebusy", post(freebusy))
        .route(
            "/v1/developer/api-keys",
            get(list_api_keys).post(create_api_key),
        )
        .route(
            "/v1/developer/api-keys/{id}",
            axum::routing::delete(revoke_api_key),
        )
        .route("/v1/webhooks", get(list_webhooks).post(create_webhook))
        .route("/v1/webhooks/{id}", axum::routing::delete(delete_webhook))
        .route("/v1/webhooks/deliveries", get(list_webhook_deliveries))
        .route(
            "/v1/webhooks/deliveries/{id}/retry",
            post(retry_webhook_delivery),
        )
        .route("/v1/webhooks/resend", post(resend_webhook))
        .route("/v1/email/test", post(test_email))
        .route("/v1/email/deliveries", get(list_email_deliveries))
        .route(
            "/v1/email/deliveries/{id}/retry",
            post(retry_email_delivery),
        )
}

fn data_response<T: serde::Serialize>(data: T) -> Response {
    envelope(serde_json::to_value(data).unwrap_or(Value::Null)).into_response()
}
fn empty_response() -> Response {
    StatusCode::NO_CONTENT.into_response()
}
fn parse_uuid(raw: &str, message: &'static str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::bad(message, "INVALID_ID"))
}
async fn require_scope(
    headers: &HeaderMap,
    state: &AppState,
    scope: &str,
) -> Result<Identity, ApiError> {
    let identity = auth::authenticate(headers, state).await?;
    auth::require_scope(&identity, scope)?;
    Ok(identity)
}
async fn calendar_role(
    state: &AppState,
    calendar_id: Uuid,
    user_id: Uuid,
) -> Result<String, ApiError> {
    sqlx::query_scalar::<_, String>(
        "SELECT CASE WHEN c.owner_id=$2 THEN 'owner' ELSE cm.role::text END \
         FROM calendars c LEFT JOIN calendar_members cm ON cm.calendar_id=c.id AND cm.user_id=$2 \
         WHERE c.id=$1 AND (c.owner_id=$2 OR cm.user_id=$2)",
    )
    .bind(calendar_id)
    .bind(user_id)
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("Calendar not found", "CALENDAR_NOT_FOUND"))
}
async fn assert_calendar_role(
    state: &AppState,
    calendar_id: Uuid,
    user_id: Uuid,
    allowed: &[&str],
) -> Result<String, ApiError> {
    let role = calendar_role(state, calendar_id, user_id).await?;
    if !allowed.contains(&role.as_str()) {
        return Err(ApiError::forbidden(
            "You do not have permission to perform this calendar action",
        ));
    }
    Ok(role)
}
async fn enqueue(
    state: &AppState,
    owner: Uuid,
    event_type: &str,
    payload: Value,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    webhooks::enqueue(&mut tx, owner, event_type, payload).await?;
    tx.commit().await?;
    Ok(())
}
fn validate_email(email: &str) -> bool {
    email.len() <= 254
        && email.contains('@')
        && email.split('@').count() == 2
        && !email.starts_with('@')
        && !email.ends_with('@')
}

// ---------- DefComm Identity authentication ----------
#[derive(Deserialize)]
struct RegisterInput {
    name: String,
    email: String,
    phone: String,
    password: String,
}
#[derive(Deserialize)]
struct LoginInput {
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    password: Option<String>,
}

async fn register(
    State(state): State<AppState>,
    Json(input): Json<RegisterInput>,
) -> Result<Response, ApiError> {
    let name = input.name.trim();
    let email = input.email.trim().to_ascii_lowercase();
    let phone = input.phone.trim();
    let phone_digits = phone.chars().filter(|ch| ch.is_ascii_digit()).count();
    if name.chars().count() < 2
        || name.chars().count() > 100
        || !validate_email(&email)
        // DefComm Identity owns password policy. Calendar only enforces a
        // transport-size bound and never invents a separate minimum length.
        || input.password.is_empty()
        || input.password.len() > 512
        || phone.len() > 32
        || phone_digits < 7
        || phone.chars().any(|ch| ch.is_control())
    {
        return Err(ApiError::bad(
            "Name, email, phone or password does not meet the required format",
            "VALIDATION_ERROR",
        ));
    }

    // Registration is delegated to the canonical DefComm account service.
    // Calendar never stores, hashes, resets or independently verifies passwords.
    let _upstream_result = state
        .identity
        .register(name, &email, phone, &input.password)
        .await?;
    Ok((StatusCode::CREATED, envelope(json!({
        "registered": true,
        "requiresLogin": true,
        "message": "Your DefComm account registration was submitted. Complete any verification requested by DefComm, then sign in with the same account."
    }))).into_response())
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<LoginInput>,
) -> Result<Response, ApiError> {
    // Two supported entry paths:
    // 1. An already-authenticated DefComm product can pass the actual DefComm
    //    bearer in Authorization. This is the same trust flow as Meeting Server.
    // 2. The Calendar sign-in form can exchange email/password at DefComm's
    //    documented POST /login endpoint, then verify the returned bearer.
    let authorization = headers
        .get(header::AUTHORIZATION)
        .map(|value| value.to_str().map(str::to_owned))
        .transpose()
        .map_err(|_| ApiError::unauth("Authorization header is invalid"))?;

    let (access_token, token_was_issued_here, expected_email) = match authorization {
        Some(value) => {
            let (scheme, token) = value.split_once(' ').ok_or_else(|| {
                ApiError::unauth("Use Authorization: Bearer <DefComm access token>")
            })?;
            if !scheme.eq_ignore_ascii_case("bearer") || token.trim().is_empty() {
                return Err(ApiError::unauth(
                    "Use Authorization: Bearer <DefComm access token>",
                ));
            }
            let token = token.trim();
            if token.starts_with("dc_live_") || token.len() > 4096 {
                return Err(ApiError::unauth(
                    "A valid DefComm user access token is required; Calendar API keys are not user sessions",
                ));
            }
            (
                token.to_owned(),
                false,
                input
                    .email
                    .as_deref()
                    .map(|v| v.trim().to_ascii_lowercase()),
            )
        }
        None => {
            let email = input
                .email
                .as_deref()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let password = input.password.as_deref().unwrap_or_default();
            if !validate_email(&email) || password.is_empty() || password.len() > 512 {
                return Err(ApiError::bad(
                    "Provide a valid DefComm email and password, or an existing DefComm bearer token",
                    "VALIDATION_ERROR",
                ));
            }
            let device_token = auth::random_token("calendar-web-", 24);
            let token = state
                .identity
                .login(&email, password, &device_token)
                .await?;
            (token, true, Some(email))
        }
    };

    // Profile verification is mandatory for both paths. This sends the exact
    // token to GET /api/user/profile with Authorization: Bearer <token>.
    let profile = match state.identity.verify(&access_token).await {
        Ok(profile) => profile,
        Err(error) => {
            if token_was_issued_here {
                state.identity.logout(&access_token).await;
            }
            return Err(error);
        }
    };
    if expected_email
        .as_deref()
        .is_some_and(|email| profile.email != email)
    {
        if token_was_issued_here {
            state.identity.logout(&access_token).await;
        }
        return Err(ApiError::unauth(
            "The verified DefComm profile does not match the supplied email address",
        ));
    }

    let user_id = match auth::persist_profile(&state, &profile).await {
        Ok(user_id) => user_id,
        Err(error) => {
            if token_was_issued_here {
                state.identity.logout(&access_token).await;
            }
            return Err(error);
        }
    };
    if let Err(error) = auth::ensure_default_calendar(&state, user_id).await {
        if token_was_issued_here {
            state.identity.logout(&access_token).await;
        }
        return Err(error);
    }
    // Link event invitations to this verified DefComm account by exact normalized email.
    // This makes pending invitations available after the invitee signs in.
    sqlx::query(
        "UPDATE event_attendees SET user_id=$1 WHERE user_id IS NULL AND lower(email)=lower($2)",
    )
    .bind(user_id)
    .bind(&profile.email)
    .execute(&state.db)
    .await?;
    let session_cookie = match auth::create_session(&state, &access_token).await {
        Ok(cookie) => cookie,
        Err(error) => {
            if token_was_issued_here {
                state.identity.logout(&access_token).await;
            }
            return Err(error);
        }
    };
    let identity = Identity {
        user_id,
        identity_subject: profile.subject,
        name: profile.name,
        email: profile.email,
        avatar_url: profile.avatar_url,
        role: profile.role,
        is_admin: profile.is_admin.unwrap_or(false),
        scopes: vec!["*".into()],
        kind: AuthKind::Defcomm,
        api_key_id: None,
        upstream_access_token: None,
    };
    let mut response = data_response(json!({"user":auth::api_user(&identity)}));
    response = auth::attach_session_cookie(response, &session_cookie, &state.config);
    Ok(response)
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    // Revoke the local session first. Upstream logout is best-effort so a
    // DefComm outage cannot leave the Calendar cookie valid.
    let mut upstream_token = match auth::revoke_session(&state, &headers) {
        Ok(token) => token,
        Err(error) => {
            tracing::warn!(
                code = error.code,
                "Calendar session revoked with a token cleanup/decryption warning"
            );
            None
        }
    };
    if upstream_token.is_none() {
        upstream_token = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .filter(|value| !value.starts_with("dc_live_") && value.len() <= 4096)
            .map(str::to_owned);
    }
    if let Some(token) = upstream_token {
        state.identity.logout(&token).await;
    }
    let mut response = data_response(json!({"loggedOut":true}));
    response = auth::clear_session_cookie(response, &state.config);
    Ok(response)
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    Ok(data_response(auth::api_user(&identity)))
}

// ---------- Calendars ----------
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateCalendar {
    name: String,
    description: Option<String>,
    timezone: Option<String>,
    color: Option<String>,
    visibility: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchCalendar {
    name: Option<String>,
    description: Option<String>,
    timezone: Option<String>,
    color: Option<String>,
    visibility: Option<String>,
}

async fn list_calendars(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:read").await?;
    let value:SqlJson<Value>=sqlx::query_scalar(
        "SELECT COALESCE(json_agg(json_build_object('id',c.id,'name',c.name,'description',c.description,'timezone',c.timezone,'color',c.color,'visibility',c.visibility,'is_default',c.is_default,'owner_id',c.owner_id,'created_at',c.created_at,'updated_at',c.updated_at,'role',CASE WHEN c.owner_id=$1 THEN 'owner' ELSE cm.role::text END) ORDER BY c.is_default DESC,c.name),'[]'::json) \
         FROM calendars c LEFT JOIN calendar_members cm ON cm.calendar_id=c.id AND cm.user_id=$1 WHERE c.owner_id=$1 OR cm.user_id=$1"
    ).bind(identity.user_id).fetch_one(&state.db).await?;
    Ok(data_response(value.0))
}
async fn create_calendar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateCalendar>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:write").await?;
    let name = input.name.trim();
    let timezone = input.timezone.unwrap_or_else(|| "UTC".into());
    let color = input.color.unwrap_or_else(|| "#2563eb".into());
    let visibility = input.visibility.unwrap_or_else(|| "private".into());
    if name.is_empty()
        || name.len() > 120
        || timezone.is_empty()
        || timezone.len() > 100
        || !valid_color(&color)
        || !matches!(visibility.as_str(), "private" | "public")
    {
        return Err(ApiError::bad(
            "Calendar fields are invalid",
            "VALIDATION_ERROR",
        ));
    }
    let mut tx = state.db.begin().await?;
    let id:Uuid=sqlx::query_scalar("INSERT INTO calendars(owner_id,name,description,timezone,color,visibility) VALUES($1,$2,$3,$4,$5,$6::calendar_visibility) RETURNING id")
        .bind(identity.user_id).bind(name).bind(input.description).bind(timezone).bind(color).bind(visibility).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO calendar_members(calendar_id,user_id,role) VALUES($1,$2,'owner')")
        .bind(id)
        .bind(identity.user_id)
        .execute(&mut *tx)
        .await?;
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "calendar.created",
        json!({"calendarId":id}),
    )
    .await?;
    tx.commit().await?;
    let value = calendar_json(&state, id, identity.user_id).await?;
    let mut value = value;
    value["role"] = json!("owner");
    Ok((StatusCode::CREATED, envelope(value)).into_response())
}
fn valid_color(value: &str) -> bool {
    value.len() == 7 && value.starts_with('#') && value[1..].chars().all(|c| c.is_ascii_hexdigit())
}
async fn calendar_json(state: &AppState, id: Uuid, user_id: Uuid) -> Result<Value, ApiError> {
    let value:SqlJson<Value>=sqlx::query_scalar("SELECT json_build_object('id',id,'owner_id',owner_id,'name',name,'description',description,'timezone',timezone,'color',color,'visibility',visibility,'is_default',is_default,'created_at',created_at,'updated_at',updated_at) FROM calendars WHERE id=$1")
        .bind(id).fetch_optional(&state.db).await?.ok_or_else(||ApiError::not_found("Calendar not found","CALENDAR_NOT_FOUND"))?;
    let role = calendar_role(state, id, user_id).await?;
    let mut result = value.0;
    result["role"] = json!(role);
    Ok(result)
}
async fn get_calendar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:read").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    let value = calendar_json(&state, id, identity.user_id).await?;
    Ok(data_response(value))
}
async fn update_calendar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<PatchCalendar>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:write").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner", "editor"]).await?;
    if let Some(name) = &input.name {
        if name.trim().is_empty() || name.len() > 120 {
            return Err(ApiError::bad(
                "Calendar name is invalid",
                "VALIDATION_ERROR",
            ));
        }
    }
    if let Some(color) = &input.color {
        if !valid_color(color) {
            return Err(ApiError::bad(
                "Calendar color must be a six-digit hex color",
                "VALIDATION_ERROR",
            ));
        }
    }
    if let Some(v) = &input.visibility {
        if !matches!(v.as_str(), "private" | "public") {
            return Err(ApiError::bad(
                "Visibility must be private or public",
                "VALIDATION_ERROR",
            ));
        }
    }
    if let Some(t) = &input.timezone {
        if t.is_empty() || t.len() > 100 {
            return Err(ApiError::bad("Timezone is invalid", "VALIDATION_ERROR"));
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE calendars SET name=COALESCE($2,name),description=COALESCE($3,description),timezone=COALESCE($4,timezone),color=COALESCE($5,color),visibility=COALESCE($6::calendar_visibility,visibility),updated_at=now() WHERE id=$1")
        .bind(id).bind(input.name.map(|v|v.trim().to_owned())).bind(input.description).bind(input.timezone).bind(input.color).bind(input.visibility).execute(&mut *tx).await?;
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "calendar.updated",
        json!({"calendarId":id}),
    )
    .await?;
    tx.commit().await?;
    Ok(data_response(
        calendar_json(&state, id, identity.user_id).await?,
    ))
}
async fn delete_calendar(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:write").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner"]).await?;
    let row = sqlx::query("SELECT is_default FROM calendars WHERE id=$1")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let is_default: bool = row
        .try_get("is_default")
        .map_err(|_| ApiError::internal())?;
    if is_default {
        let count: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM calendars WHERE owner_id=$1 AND is_default=true",
        )
        .bind(identity.user_id)
        .fetch_one(&state.db)
        .await?;
        if count <= 1 {
            return Err(ApiError::conflict(
                "You must keep at least one default calendar",
                "DEFAULT_CALENDAR_REQUIRED",
            ));
        }
    }
    sqlx::query("DELETE FROM calendars WHERE id=$1")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(empty_response())
}
async fn list_members(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:read").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner", "editor", "viewer"]).await?;
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(x.item ORDER BY x.created_at),'[]'::json) FROM (SELECT json_build_object('id',u.id,'name',u.name,'email',u.email,'role',cm.role,'status','accepted','createdAt',cm.created_at) AS item,cm.created_at FROM calendar_members cm JOIN users u ON u.id=cm.user_id WHERE cm.calendar_id=$1 UNION ALL SELECT json_build_object('id',ci.id,'name',NULL,'email',ci.email,'role',ci.role,'status',ci.status,'createdAt',ci.created_at),ci.created_at FROM calendar_invitations ci WHERE ci.calendar_id=$1 AND ci.status='pending') x").bind(id).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
#[derive(Deserialize)]
struct AddMember {
    email: String,
    role: Option<String>,
}
async fn add_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<AddMember>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:write").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner"]).await?;
    let email = input.email.trim().to_lowercase();
    let role = input.role.unwrap_or_else(|| "viewer".into());
    if !validate_email(&email) || !matches!(role.as_str(), "editor" | "viewer") {
        return Err(ApiError::bad(
            "Member email or role is invalid",
            "VALIDATION_ERROR",
        ));
    }
    if email == identity.email.to_ascii_lowercase() {
        return Err(ApiError::conflict(
            "The calendar owner already has owner access",
            "OWNER_ALREADY_MEMBER",
        ));
    }
    let existing_member: Option<Uuid> = sqlx::query_scalar("SELECT cm.user_id FROM calendar_members cm JOIN users u ON u.id=cm.user_id WHERE cm.calendar_id=$1 AND lower(u.email)=lower($2) LIMIT 1")
        .bind(id).bind(&email).fetch_optional(&state.db).await?;
    if let Some(user_id) = existing_member {
        sqlx::query("UPDATE calendar_members SET role=$3::calendar_role WHERE calendar_id=$1 AND user_id=$2")
            .bind(id).bind(user_id).bind(&role).execute(&state.db).await?;
        return Ok((
            StatusCode::OK,
            envelope(json!({"userId":user_id,"email":email,"role":role,"status":"accepted"})),
        )
            .into_response());
    }
    let calendar_name: String = sqlx::query_scalar("SELECT name FROM calendars WHERE id=$1")
        .bind(id)
        .fetch_one(&state.db)
        .await?;
    let proposed_id = Uuid::new_v4();
    let mut tx = state.db.begin().await?;
    let invitation_id: Uuid = sqlx::query_scalar("INSERT INTO calendar_invitations(id,calendar_id,invited_by,email,role,status,expires_at) VALUES($1,$2,$3,$4,$5::calendar_role,'pending',now()+interval '30 days') ON CONFLICT(calendar_id,email) DO UPDATE SET invited_by=EXCLUDED.invited_by,role=EXCLUDED.role,status='pending',expires_at=now()+interval '30 days',accepted_by=NULL,accepted_at=NULL,updated_at=now() RETURNING id")
        .bind(proposed_id).bind(id).bind(identity.user_id).bind(&email).bind(&role).fetch_one(&mut *tx).await?;
    let invitation_url = format!(
        "{}/calendar?invitation={invitation_id}",
        state.config.calendar_web_base_url.trim_end_matches('/')
    );
    mailer::enqueue_calendar_invitation(&mut tx, identity.user_id, &email, json!({"calendarName":calendar_name,"inviterName":identity.name,"role":role.clone(),"calendarUrl":invitation_url})) .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED,envelope(json!({"invitationId":invitation_id,"email":email,"role":role,"status":"pending","message":"Invitation queued. The recipient can accept it after signing in with this email address."}))).into_response())
}
async fn remove_member(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((raw, user_raw)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:write").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    let user_id = parse_uuid(&user_raw, "Invalid user ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner"]).await?;
    if user_id == identity.user_id {
        return Err(ApiError::conflict(
            "Calendar owner cannot remove themselves",
            "OWNER_CANNOT_LEAVE",
        ));
    }
    sqlx::query(
        "DELETE FROM calendar_members WHERE calendar_id=$1 AND user_id=$2 AND role<>'owner'",
    )
    .bind(id)
    .bind(user_id)
    .execute(&state.db)
    .await?;
    Ok(empty_response())
}

// ---------- Invitations ----------
async fn list_invitations(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:read").await?;
    let calendar: SqlJson<Value> = sqlx::query_scalar(
        "SELECT COALESCE(json_agg(json_build_object('id',ci.id,'type','calendar','calendarId',ci.calendar_id,'calendarName',c.name,'email',ci.email,'role',ci.role,'status',ci.status,'createdAt',ci.created_at,'expiresAt',ci.expires_at) ORDER BY ci.created_at DESC),'[]'::json) FROM calendar_invitations ci JOIN calendars c ON c.id=ci.calendar_id WHERE lower(ci.email)=lower($1) AND ci.status='pending' AND ci.expires_at>now()"
    ).bind(&identity.email).fetch_one(&state.db).await?;
    let events: SqlJson<Value> = sqlx::query_scalar(
        "SELECT COALESCE(json_agg(json_build_object('id',a.id,'type','event','eventId',e.id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'calendarId',e.calendar_id,'calendarName',c.name,'organizerName',u.name,'response',a.response,'meetingUrl',e.conference_url,'createdAt',a.created_at) ORDER BY e.starts_at),'[]'::json) FROM event_attendees a JOIN calendar_events e ON e.id=a.event_id JOIN calendars c ON c.id=e.calendar_id JOIN users u ON u.id=e.organizer_id WHERE a.user_id=$1 AND a.response='needs_action' AND e.status<>'cancelled'"
    ).bind(identity.user_id).fetch_one(&state.db).await?;
    Ok(data_response(
        json!({"calendar":calendar.0,"events":events.0}),
    ))
}

#[derive(Deserialize)]
struct InvitationResponse {
    response: String,
}

async fn respond_calendar_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<InvitationResponse>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "calendar:read").await?;
    let id = parse_uuid(&raw, "Invalid invitation ID")?;
    if !matches!(input.response.as_str(), "accepted" | "declined") {
        return Err(ApiError::bad(
            "Response must be accepted or declined",
            "INVALID_INVITATION_RESPONSE",
        ));
    }
    let mut tx = state.db.begin().await?;
    let invitation = sqlx::query("SELECT calendar_id,role FROM calendar_invitations WHERE id=$1 AND lower(email)=lower($2) AND status='pending' AND expires_at>now() FOR UPDATE")
        .bind(id).bind(&identity.email).fetch_optional(&mut *tx).await?.ok_or_else(|| ApiError::not_found("Invitation not found or no longer available for this account", "INVITATION_NOT_FOUND"))?;
    let calendar_id: Uuid = invitation
        .try_get("calendar_id")
        .map_err(|_| ApiError::internal())?;
    let role: String = invitation
        .try_get("role")
        .map_err(|_| ApiError::internal())?;
    if input.response == "accepted" {
        sqlx::query("INSERT INTO calendar_members(calendar_id,user_id,role) VALUES($1,$2,$3::calendar_role) ON CONFLICT(calendar_id,user_id) DO UPDATE SET role=EXCLUDED.role")
            .bind(calendar_id).bind(identity.user_id).bind(&role).execute(&mut *tx).await?;
    }
    sqlx::query("UPDATE calendar_invitations SET status=$2,accepted_by=CASE WHEN $2='accepted' THEN $3 ELSE NULL END,accepted_at=CASE WHEN $2='accepted' THEN now() ELSE NULL END,updated_at=now() WHERE id=$1")
        .bind(id).bind(if input.response == "accepted" { "accepted" } else { "declined" }).bind(identity.user_id).execute(&mut *tx).await?;
    let owner_id: Uuid = sqlx::query_scalar("SELECT owner_id FROM calendars WHERE id=$1")
        .bind(calendar_id)
        .fetch_one(&mut *tx)
        .await?;
    webhooks::enqueue(&mut tx, owner_id, if input.response == "accepted" { "calendar.member_joined" } else { "calendar.invitation_declined" }, json!({"calendarId":calendar_id,"userId":identity.user_id,"email":identity.email,"role":role})).await?;
    tx.commit().await?;
    Ok(data_response(
        json!({"invitationId":id,"calendarId":calendar_id,"response":input.response}),
    ))
}

async fn respond_event_invitation(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<InvitationResponse>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:read").await?;
    let id = parse_uuid(&raw, "Invalid event ID")?;
    if !matches!(
        input.response.as_str(),
        "accepted" | "declined" | "tentative"
    ) {
        return Err(ApiError::bad(
            "Response must be accepted, declined or tentative",
            "INVALID_INVITATION_RESPONSE",
        ));
    }
    let mut tx = state.db.begin().await?;
    let result = sqlx::query("UPDATE event_attendees SET response=$3::attendee_status,responded_at=now() WHERE event_id=$1 AND user_id=$2 AND response IN ('needs_action','accepted','declined','tentative') RETURNING event_id")
        .bind(id).bind(identity.user_id).bind(&input.response).fetch_optional(&mut *tx).await?;
    if result.is_none() {
        return Err(ApiError::not_found(
            "Event invitation not found for this account",
            "INVITATION_NOT_FOUND",
        ));
    }
    let row = sqlx::query("SELECT organizer_id,calendar_id FROM calendar_events WHERE id=$1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let organizer_id: Uuid = row
        .try_get("organizer_id")
        .map_err(|_| ApiError::internal())?;
    let calendar_id: Uuid = row
        .try_get("calendar_id")
        .map_err(|_| ApiError::internal())?;
    webhooks::enqueue(&mut tx, organizer_id, "event.attendee_responded", json!({"eventId":id,"calendarId":calendar_id,"attendeeUserId":identity.user_id,"attendeeEmail":identity.email,"response":input.response.clone()})).await?;
    tx.commit().await?;
    Ok(data_response(
        json!({"eventId":id,"response":input.response}),
    ))
}

async fn download_event_ics(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:read").await?;
    let id = parse_uuid(&raw, "Invalid event ID")?;
    let row = sqlx::query("SELECT e.title,e.description,e.location,e.starts_at,e.ends_at,e.status,e.conference_url,e.timezone,e.all_day FROM calendar_events e JOIN calendars c ON c.id=e.calendar_id WHERE e.id=$1 AND (c.owner_id=$2 OR EXISTS(SELECT 1 FROM calendar_members cm WHERE cm.calendar_id=c.id AND cm.user_id=$2) OR EXISTS(SELECT 1 FROM event_attendees a WHERE a.event_id=e.id AND a.user_id=$2 AND a.response IN ('accepted','tentative'))) ")
        .bind(id).bind(identity.user_id).fetch_optional(&state.db).await?.ok_or_else(||ApiError::not_found("Event not found or not available to this account","EVENT_NOT_FOUND"))?;
    let title: String = row.try_get("title").map_err(|_| ApiError::internal())?;
    let description: Option<String> = row
        .try_get("description")
        .map_err(|_| ApiError::internal())?;
    let location: Option<String> = row.try_get("location").map_err(|_| ApiError::internal())?;
    let start: DateTime<Utc> = row.try_get("starts_at").map_err(|_| ApiError::internal())?;
    let end: DateTime<Utc> = row.try_get("ends_at").map_err(|_| ApiError::internal())?;
    let url: Option<String> = row
        .try_get("conference_url")
        .map_err(|_| ApiError::internal())?;
    let all_day: bool = row.try_get("all_day").map_err(|_| ApiError::internal())?;
    let ics_escape = |value: &str| {
        value
            .replace('\\', "\\\\")
            .replace(';', "\\;")
            .replace(',', "\\,")
            .replace('\n', "\\n")
            .replace('\r', "")
    };
    let (start_value, end_value) = if all_day {
        (
            format!(";VALUE=DATE:{}", start.format("%Y%m%d")),
            format!(
                ";VALUE=DATE:{}",
                (end + chrono::Duration::days(1)).format("%Y%m%d")
            ),
        )
    } else {
        (
            format!(":{}", start.format("%Y%m%dT%H%M%SZ")),
            format!(":{}", end.format("%Y%m%dT%H%M%SZ")),
        )
    };
    let mut body = format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//DefComm//Calendar//EN\r\nCALSCALE:GREGORIAN\r\nBEGIN:VEVENT\r\nUID:{id}@calendar.defcomm.ng\r\nDTSTAMP:{}\r\nDTSTART{}\r\nDTEND{}\r\nSUMMARY:{}\r\n",
        Utc::now().format("%Y%m%dT%H%M%SZ"),
        start_value,
        end_value,
        ics_escape(&title)
    );
    if let Some(value) = description.filter(|v| !v.is_empty()) {
        body.push_str(&format!("DESCRIPTION:{}\r\n", ics_escape(&value)));
    }
    if let Some(value) = location.filter(|v| !v.is_empty()) {
        body.push_str(&format!("LOCATION:{}\r\n", ics_escape(&value)));
    }
    if let Some(value) = url.filter(|v| v.starts_with("https://")) {
        body.push_str(&format!("URL:{}\r\n", ics_escape(&value)));
    }
    body.push_str("END:VEVENT\r\nEND:VCALENDAR\r\n");
    let mut response = body.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        "text/calendar; charset=utf-8".parse().unwrap(),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        format!("attachment; filename=defcomm-event-{id}.ics")
            .parse()
            .unwrap(),
    );
    Ok(response)
}

// ---------- Events ----------
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AttendeeInput {
    email: String,
    name: Option<String>,
    #[serde(default)]
    optional: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateEvent {
    calendar_id: Uuid,
    title: String,
    description: Option<String>,
    location: Option<String>,
    starts_at: DateTime<Utc>,
    ends_at: DateTime<Utc>,
    timezone: Option<String>,
    #[serde(default)]
    all_day: bool,
    recurrence_rule: Option<String>,
    status: Option<String>,
    visibility: Option<String>,
    #[serde(default)]
    attendees: Vec<AttendeeInput>,
    #[serde(default)]
    create_meet_link: bool,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PatchEvent {
    title: Option<String>,
    description: Option<String>,
    location: Option<String>,
    starts_at: Option<DateTime<Utc>>,
    ends_at: Option<DateTime<Utc>>,
    timezone: Option<String>,
    all_day: Option<bool>,
    recurrence_rule: Option<String>,
    status: Option<String>,
    visibility: Option<String>,
    attendees: Option<Vec<AttendeeInput>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EventsQuery {
    calendar_id: Option<String>,
    calendar_ids: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
}
fn validate_event_fields(
    title: &str,
    timezone: &str,
    status: &str,
    visibility: &str,
    attendees: &[AttendeeInput],
) -> Result<(), ApiError> {
    if title.trim().is_empty()
        || title.len() > 250
        || title.chars().any(char::is_control)
        || timezone.is_empty()
        || timezone.len() > 100
        || !matches!(status, "confirmed" | "tentative" | "cancelled")
        || !matches!(visibility, "default" | "private" | "public")
        || attendees.len() > 200
    {
        return Err(ApiError::bad(
            "Event fields are invalid",
            "VALIDATION_ERROR",
        ));
    }
    if attendees
        .iter()
        .any(|a| !validate_email(&a.email) || a.name.as_ref().is_some_and(|n| n.len() > 100))
    {
        return Err(ApiError::bad(
            "One or more attendee details are invalid",
            "VALIDATION_ERROR",
        ));
    }
    Ok(())
}
async fn event_json(state: &AppState, id: Uuid) -> Result<Value, ApiError> {
    let value:SqlJson<Value>=sqlx::query_scalar(
        "SELECT json_build_object('id',e.id,'calendarId',e.calendar_id,'organizerId',e.organizer_id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'allDay',e.all_day,'recurrenceRule',e.recurrence_rule,'status',e.status,'visibility',e.visibility,'conferenceProvider',e.conference_provider,'conferenceUrl',e.conference_url,'meetingRoomId',e.meeting_room_id,'meetingRoomCode',e.meeting_room_code,'meetingStatus',e.meeting_status,'createdAt',e.created_at,'updatedAt',e.updated_at,'attendees',COALESCE((SELECT json_agg(json_build_object('id',a.id,'email',a.email,'name',a.name,'response',a.response,'optional',a.is_optional)) FROM event_attendees a WHERE a.event_id=e.id),'[]'::json)) FROM calendar_events e WHERE e.id=$1"
    ).bind(id).fetch_optional(&state.db).await?.ok_or_else(||ApiError::not_found("Event not found","EVENT_NOT_FOUND"))?;
    Ok(value.0)
}
async fn list_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EventsQuery>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:read").await?;
    if matches!((&query.from,&query.to),(Some(from),Some(to)) if to<=from) {
        return Err(ApiError::bad(
            "The event date range is invalid",
            "INVALID_EVENT_RANGE",
        ));
    }
    let requested: Option<Vec<Uuid>> = if let Some(raw) = query.calendar_ids.or(query.calendar_id) {
        let values: Vec<Uuid> = raw
            .split(',')
            .filter(|s| !s.is_empty())
            .map(|s| parse_uuid(s, "Invalid calendar ID in query"))
            .collect::<Result<_, _>>()?;
        if values.len() > 100 {
            return Err(ApiError::bad(
                "A maximum of 100 calendars can be queried at once",
                "TOO_MANY_CALENDARS",
            ));
        }
        Some(values)
    } else {
        None
    };
    if requested.as_ref().is_some_and(|v| v.is_empty()) {
        return Ok(data_response(Vec::<Value>::new()));
    }
    let visible:Vec<Uuid>=sqlx::query_scalar("SELECT c.id FROM calendars c LEFT JOIN calendar_members cm ON cm.calendar_id=c.id AND cm.user_id=$1 WHERE (c.owner_id=$1 OR cm.user_id=$1) AND ($2::uuid[] IS NULL OR c.id=ANY($2))")
        .bind(identity.user_id).bind(requested.clone()).fetch_all(&state.db).await?;
    if requested
        .as_ref()
        .is_some_and(|ids| ids.iter().any(|id| !visible.contains(id)))
    {
        return Err(ApiError::forbidden(
            "One or more calendars are not accessible",
        ));
    }
    let values:SqlJson<Value>=sqlx::query_scalar(
        "SELECT COALESCE(json_agg(x.event ORDER BY x.starts_at),'[]'::json) FROM (SELECT e.starts_at,json_build_object('id',e.id,'calendarId',e.calendar_id,'organizerId',e.organizer_id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'allDay',e.all_day,'recurrenceRule',e.recurrence_rule,'status',e.status,'visibility',e.visibility,'conferenceProvider',e.conference_provider,'conferenceUrl',e.conference_url,'meetingRoomId',e.meeting_room_id,'meetingRoomCode',e.meeting_room_code,'meetingStatus',e.meeting_status,'createdAt',e.created_at,'updatedAt',e.updated_at,'isInvitation',EXISTS(SELECT 1 FROM event_attendees mine WHERE mine.event_id=e.id AND mine.user_id=$2 AND mine.response IN ('accepted','tentative')),'invitationResponse',(SELECT mine.response::text FROM event_attendees mine WHERE mine.event_id=e.id AND mine.user_id=$2 LIMIT 1),'attendees',COALESCE((SELECT json_agg(json_build_object('id',a.id,'email',a.email,'name',a.name,'response',a.response,'optional',a.is_optional)) FROM event_attendees a WHERE a.event_id=e.id),'[]'::json)) AS event FROM calendar_events e JOIN calendars c ON c.id=e.calendar_id WHERE (e.calendar_id=ANY($1) OR EXISTS(SELECT 1 FROM event_attendees mine WHERE mine.event_id=e.id AND mine.user_id=$2 AND mine.response IN ('accepted','tentative'))) AND e.status<>'cancelled' AND (e.visibility<>'private' OR e.organizer_id=$2 OR c.owner_id=$2 OR EXISTS(SELECT 1 FROM event_attendees mine WHERE mine.event_id=e.id AND mine.user_id=$2 AND mine.response IN ('accepted','tentative'))) AND ($3::timestamptz IS NULL OR e.ends_at >= $3) AND ($4::timestamptz IS NULL OR e.starts_at < $4) ORDER BY e.starts_at LIMIT 2000) x"
    ).bind(visible).bind(identity.user_id).bind(query.from).bind(query.to).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
async fn create_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateEvent>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:write").await?;
    if input.ends_at <= input.starts_at {
        return Err(ApiError::bad(
            "Event end must be after its start",
            "INVALID_EVENT_RANGE",
        ));
    }
    let timezone = input.timezone.unwrap_or_else(|| "UTC".into());
    let status = input.status.unwrap_or_else(|| "confirmed".into());
    let visibility = input.visibility.unwrap_or_else(|| "default".into());
    validate_event_fields(
        &input.title,
        &timezone,
        &status,
        &visibility,
        &input.attendees,
    )?;
    if input.description.as_ref().is_some_and(|v| v.len() > 10000)
        || input.location.as_ref().is_some_and(|v| v.len() > 1000)
        || input
            .recurrence_rule
            .as_ref()
            .is_some_and(|v| v.len() > 1000)
    {
        return Err(ApiError::bad(
            "Event description, location or recurrence rule is too long",
            "VALIDATION_ERROR",
        ));
    }
    assert_calendar_role(
        &state,
        input.calendar_id,
        identity.user_id,
        &["owner", "editor"],
    )
    .await?;
    if input.create_meet_link {
        if !state.config.meeting_creation_enabled {
            return Err(ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "MEETING_INTEGRATION_DISABLED",
                "DefComm Meeting room creation is disabled in this environment. Enable it only when this environment is authorized to create rooms on the configured Meeting Server.",
            ));
        }
        // An API key cannot silently create a personal room: the Meeting Server
        // must receive the real user's DefComm identity token and own the room.
        auth::user_only(&identity)?;
    }

    if input.create_meet_link {
        meet::require_active_subscription(&state, &identity)
            .await
            .map_err(|failure| {
                let status = if failure.uncertain {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::PAYMENT_REQUIRED
                };
                ApiError::new(status, "MEETING_SUBSCRIPTION_REQUIRED", failure.message)
            })?;
    }

    let event_id = Uuid::new_v4();
    let mail_version = Uuid::new_v4().to_string();
    let calendar_url = format!(
        "{}/calendar?event={event_id}",
        state.config.calendar_web_base_url
    );
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "INSERT INTO calendar_events(id,calendar_id,organizer_id,title,description,location,starts_at,ends_at,timezone,all_day,recurrence_rule,status,visibility,conference_provider,conference_url,meeting_status) \
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12::event_status,$13,NULL,NULL,$14)"
    )
    .bind(event_id)
    .bind(input.calendar_id)
    .bind(identity.user_id)
    .bind(input.title.trim())
    .bind(input.description.as_deref())
    .bind(input.location.as_deref())
    .bind(input.starts_at)
    .bind(input.ends_at)
    .bind(&timezone)
    .bind(input.all_day)
    .bind(input.recurrence_rule.as_deref())
    .bind(&status)
    .bind(&visibility)
    .bind(if input.create_meet_link { "provisioning" } else { "none" })
    .execute(&mut *tx).await?;

    for attendee in &input.attendees {
        sqlx::query("INSERT INTO event_attendees(event_id,email,name,is_optional) VALUES($1,$2,$3,$4) ON CONFLICT(event_id,email) DO NOTHING")
            .bind(event_id)
            .bind(attendee.email.trim().to_ascii_lowercase())
            .bind(attendee.name.as_deref())
            .bind(attendee.optional)
            .execute(&mut *tx).await?;
    }

    sqlx::query("UPDATE event_attendees a SET user_id=u.id FROM users u WHERE a.event_id=$1 AND a.user_id IS NULL AND lower(a.email)=lower(u.email)")
        .bind(event_id).execute(&mut *tx).await?;

    let invitation_payload = json!({
        "title": input.title.trim(),
        "description": input.description,
        "location": input.location,
        "startsAt": input.starts_at.to_rfc3339(),
        "endsAt": input.ends_at.to_rfc3339(),
        "timezone": timezone,
        "organizerName": identity.name,
        "calendarUrl": calendar_url,
        "meetingUrl": ""
    });
    mailer::enqueue_for_attendees(
        &mut tx,
        identity.user_id,
        event_id,
        "event_invitation",
        &mail_version,
        invitation_payload,
        if input.create_meet_link { 30 } else { 0 },
    )
    .await?;

    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "event.created",
        json!({"eventId":event_id,"calendarId":input.calendar_id}),
    )
    .await?;
    tx.commit().await?;

    // Meeting creation is deliberately performed after the calendar event has
    // committed. A remote timeout may mean the Meeting Server created a room;
    // such cases are recorded as needs_reconciliation and never auto-retried.
    if input.create_meet_link {
        match meet::create_room(
            &state,
            &identity,
            event_id,
            &input.title,
            input.description.as_deref(),
        )
        .await
        {
            Ok(room) => {
                sqlx::query(
                    "UPDATE calendar_events SET conference_provider='defcomm_meet',conference_url=$2,meeting_room_id=$3,meeting_room_code=$4,meeting_status='ready',updated_at=now() WHERE id=$1"
                )
                .bind(event_id).bind(&room.join_url).bind(room.id).bind(&room.code)
                .execute(&state.db).await?;
                // The invitation rows were committed with the event. Fill the
                // trusted join URL before their 30-second scheduled delivery.
                let mut email_tx = state.db.begin().await?;
                sqlx::query(
                    "UPDATE email_outbox SET payload=jsonb_set(payload,'{meetingUrl}',to_jsonb($2::text),true),updated_at=now() \
                     WHERE event_id=$1 AND template_key='event_invitation' AND status IN ('pending','retrying','dead') AND outcome_uncertain=false"
                ).bind(event_id).bind(&room.join_url).execute(&mut *email_tx).await?;
                let invitation_already_claimed: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM email_outbox WHERE event_id=$1 AND template_key='event_invitation' AND status IN ('sent','sending'))"
                ).bind(event_id).fetch_one(&mut *email_tx).await?;
                if invitation_already_claimed {
                    let follow_up = json!({
                        "title": input.title.trim(),
                        "description": input.description,
                        "location": input.location,
                        "startsAt": input.starts_at.to_rfc3339(),
                        "endsAt": input.ends_at.to_rfc3339(),
                        "timezone": timezone,
                        "organizerName": identity.name,
                        "calendarUrl": calendar_url,
                        "meetingUrl": room.join_url
                    });
                    mailer::enqueue_for_attendees(
                        &mut email_tx,
                        identity.user_id,
                        event_id,
                        "event_updated",
                        &format!("meeting-ready:{}", room.code),
                        follow_up,
                        0,
                    )
                    .await?;
                }
                email_tx.commit().await?;
            }
            Err(failure) => {
                let meeting_status = if failure.uncertain {
                    "needs_reconciliation"
                } else {
                    "failed"
                };
                sqlx::query(
                    "UPDATE calendar_events SET meeting_status=$2,updated_at=now() WHERE id=$1",
                )
                .bind(event_id)
                .bind(meeting_status)
                .execute(&state.db)
                .await?;
                tracing::warn!(event_id=%event_id, meeting_status, reason=failure.message, "DefComm Meeting room was not provisioned");
            }
        }
    }
    Ok((
        StatusCode::CREATED,
        envelope(event_json(&state, event_id).await?),
    )
        .into_response())
}

async fn reconcile_event_meeting(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    auth::user_only(&identity)?;
    let event_id = parse_uuid(&raw, "Invalid event ID")?;
    let row = sqlx::query(
        "SELECT organizer_id,title,description,location,starts_at,ends_at,timezone,calendar_id,meeting_status FROM calendar_events WHERE id=$1"
    ).bind(event_id).fetch_optional(&state.db).await?
        .ok_or_else(|| ApiError::not_found("Event not found", "EVENT_NOT_FOUND"))?;
    let organizer_id: Uuid = row
        .try_get("organizer_id")
        .map_err(|_| ApiError::internal())?;
    let meeting_status: String = row
        .try_get("meeting_status")
        .map_err(|_| ApiError::internal())?;
    if organizer_id != identity.user_id {
        return Err(ApiError::forbidden(
            "Only the event organizer can reconcile its DefComm Meeting room",
        ));
    }
    if !matches!(
        meeting_status.as_str(),
        "needs_reconciliation" | "provisioning"
    ) {
        return Err(ApiError::conflict(
            "This event does not have a meeting room awaiting reconciliation",
            "MEETING_NOT_RECONCILABLE",
        ));
    }
    let room = meet::reconcile_room(&state, &identity, event_id)
        .await
        .map_err(|failure| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "MEETING_RECONCILIATION_UNAVAILABLE",
                failure.message,
            )
        })?;
    let Some(room) = room else {
        return Err(ApiError::conflict(
            "No matching room is visible in the organizer's DefComm Meeting room list yet. Calendar did not create another room. Retry this check later or contact support.",
            "MEETING_ROOM_NOT_FOUND",
        ));
    };
    let title: String = row.try_get("title").map_err(|_| ApiError::internal())?;
    let description: Option<String> = row
        .try_get("description")
        .map_err(|_| ApiError::internal())?;
    let location: Option<String> = row.try_get("location").map_err(|_| ApiError::internal())?;
    let starts_at: DateTime<Utc> = row.try_get("starts_at").map_err(|_| ApiError::internal())?;
    let ends_at: DateTime<Utc> = row.try_get("ends_at").map_err(|_| ApiError::internal())?;
    let timezone: String = row.try_get("timezone").map_err(|_| ApiError::internal())?;
    let calendar_id: Uuid = row
        .try_get("calendar_id")
        .map_err(|_| ApiError::internal())?;
    let calendar_url = format!(
        "{}/calendar?event={event_id}",
        state.config.calendar_web_base_url
    );
    let mut tx = state.db.begin().await?;
    sqlx::query(
        "UPDATE calendar_events SET conference_provider='defcomm_meet',conference_url=$2,meeting_room_id=$3,meeting_room_code=$4,meeting_status='ready',updated_at=now() WHERE id=$1 AND organizer_id=$5"
    ).bind(event_id).bind(&room.join_url).bind(room.id).bind(&room.code).bind(identity.user_id)
        .execute(&mut *tx).await?;
    sqlx::query(
        "UPDATE email_outbox SET payload=jsonb_set(payload,'{meetingUrl}',to_jsonb($2::text),true),updated_at=now() WHERE event_id=$1 AND template_key='event_invitation' AND status IN ('pending','retrying','dead') AND outcome_uncertain=false"
    ).bind(event_id).bind(&room.join_url).execute(&mut *tx).await?;
    let invitation_already_claimed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM email_outbox WHERE event_id=$1 AND template_key='event_invitation' AND status IN ('sent','sending'))"
    ).bind(event_id).fetch_one(&mut *tx).await?;
    if invitation_already_claimed {
        let follow_up = json!({
            "title": title,
            "description": description,
            "location": location,
            "startsAt": starts_at.to_rfc3339(),
            "endsAt": ends_at.to_rfc3339(),
            "timezone": timezone,
            "organizerName": identity.name,
            "calendarUrl": calendar_url,
            "meetingUrl": room.join_url
        });
        mailer::enqueue_for_attendees(
            &mut tx,
            identity.user_id,
            event_id,
            "event_updated",
            &format!("meeting-ready:{}", room.code),
            follow_up,
            0,
        )
        .await?;
    }
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "event.meeting_ready",
        json!({"eventId":event_id,"calendarId":calendar_id,"roomCode":room.code}),
    )
    .await?;
    tx.commit().await?;
    Ok(data_response(event_json(&state, event_id).await?))
}

async fn get_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:read").await?;
    let id = parse_uuid(&raw, "Invalid event ID")?;
    let event = event_json(&state, id).await?;
    let calendar_id = parse_uuid(
        event["calendarId"]
            .as_str()
            .ok_or_else(ApiError::internal)?,
        "Invalid calendar reference",
    )?;
    let role: Option<String> = sqlx::query_scalar("SELECT CASE WHEN c.owner_id=$2 THEN 'owner' ELSE cm.role::text END FROM calendars c LEFT JOIN calendar_members cm ON cm.calendar_id=c.id AND cm.user_id=$2 WHERE c.id=$1 AND (c.owner_id=$2 OR cm.user_id=$2)")
        .bind(calendar_id).bind(identity.user_id).fetch_optional(&state.db).await?;
    let is_attendee: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM event_attendees WHERE event_id=$1 AND user_id=$2 AND response IN ('accepted','tentative'))")
        .bind(id).bind(identity.user_id).fetch_one(&state.db).await?;
    let organizer_id = event["organizerId"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok());
    if role.is_none() && !is_attendee {
        return Err(ApiError::not_found("Event not found", "EVENT_NOT_FOUND"));
    }
    if event["visibility"].as_str() == Some("private")
        && role.as_deref() != Some("owner")
        && organizer_id != Some(identity.user_id)
        && !is_attendee
    {
        return Err(ApiError::not_found("Event not found", "EVENT_NOT_FOUND"));
    }
    Ok(data_response(event))
}
async fn update_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<PatchEvent>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:write").await?;
    let id = parse_uuid(&raw, "Invalid event ID")?;
    let current = event_json(&state, id).await?;
    let calendar_id = parse_uuid(
        current["calendarId"]
            .as_str()
            .ok_or_else(ApiError::internal)?,
        "Invalid calendar reference",
    )?;
    let role =
        assert_calendar_role(&state, calendar_id, identity.user_id, &["owner", "editor"]).await?;
    let event_organizer = current["organizerId"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok());
    if current["visibility"].as_str() == Some("private")
        && role != "owner"
        && event_organizer != Some(identity.user_id)
    {
        return Err(ApiError::not_found("Event not found", "EVENT_NOT_FOUND"));
    }
    let title = input
        .title
        .unwrap_or_else(|| current["title"].as_str().unwrap_or_default().to_owned());
    let starts = input.starts_at.unwrap_or_else(|| {
        current["startsAt"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(Utc::now)
    });
    let ends = input.ends_at.unwrap_or_else(|| {
        current["endsAt"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or_else(Utc::now)
    });
    if ends <= starts {
        return Err(ApiError::bad(
            "Event end must be after its start",
            "INVALID_EVENT_RANGE",
        ));
    }
    let timezone = input
        .timezone
        .unwrap_or_else(|| current["timezone"].as_str().unwrap_or("UTC").into());
    let status = input
        .status
        .unwrap_or_else(|| current["status"].as_str().unwrap_or("confirmed").into());
    let visibility = input
        .visibility
        .unwrap_or_else(|| current["visibility"].as_str().unwrap_or("default").into());
    if title.trim().is_empty()
        || title.len() > 250
        || title.chars().any(char::is_control)
        || timezone.is_empty()
        || timezone.len() > 100
        || !matches!(status.as_str(), "confirmed" | "tentative" | "cancelled")
        || !matches!(visibility.as_str(), "default" | "private" | "public")
    {
        return Err(ApiError::bad(
            "Event fields are invalid",
            "VALIDATION_ERROR",
        ));
    }
    let description = input
        .description
        .or_else(|| current["description"].as_str().map(str::to_owned));
    let location = input
        .location
        .or_else(|| current["location"].as_str().map(str::to_owned));
    let recurrence = input
        .recurrence_rule
        .or_else(|| current["recurrenceRule"].as_str().map(str::to_owned));
    let all_day = input
        .all_day
        .unwrap_or(current["allDay"].as_bool().unwrap_or(false));
    let mut tx = state.db.begin().await?;
    sqlx::query("UPDATE calendar_events SET title=$2,description=$3,location=$4,starts_at=$5,ends_at=$6,timezone=$7,all_day=$8,recurrence_rule=$9,status=$10::event_status,visibility=$11,updated_at=now() WHERE id=$1")
        .bind(id).bind(title.trim()).bind(&description).bind(&location).bind(starts).bind(ends).bind(&timezone).bind(all_day).bind(&recurrence).bind(&status).bind(&visibility).execute(&mut *tx).await?;
    if let Some(attendees) = input.attendees {
        if attendees.len() > 200
            || attendees.iter().any(|a| {
                !validate_email(&a.email) || a.name.as_ref().is_some_and(|name| name.len() > 100)
            })
        {
            return Err(ApiError::bad(
                "Attendee details are invalid",
                "VALIDATION_ERROR",
            ));
        }
        sqlx::query("DELETE FROM event_attendees WHERE event_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for attendee in attendees {
            sqlx::query("INSERT INTO event_attendees(event_id,email,name,is_optional,user_id) VALUES($1,$2,$3,$4,(SELECT id FROM users WHERE lower(email)=lower($2) LIMIT 1)) ON CONFLICT(event_id,email) DO NOTHING")
                .bind(id).bind(attendee.email.trim().to_ascii_lowercase()).bind(attendee.name).bind(attendee.optional).execute(&mut *tx).await?;
        }
    }
    let event_type = if status == "cancelled" {
        "event.cancelled"
    } else {
        "event.updated"
    };
    let template = if status == "cancelled" {
        "event_cancelled"
    } else {
        "event_updated"
    };
    let version = Uuid::new_v4().to_string();
    let payload = json!({
        "title": title.trim(), "description": description, "location": location,
        "startsAt": starts.to_rfc3339(), "endsAt": ends.to_rfc3339(), "timezone": timezone,
        "organizerName": identity.name,
        "calendarUrl": format!("{}/calendar?event={id}", state.config.calendar_web_base_url),
        "meetingUrl": current["conferenceUrl"].as_str().unwrap_or("")
    });
    mailer::enqueue_for_attendees(
        &mut tx,
        identity.user_id,
        id,
        template,
        &version,
        payload,
        0,
    )
    .await?;
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        event_type,
        json!({"eventId":id,"calendarId":calendar_id}),
    )
    .await?;
    tx.commit().await?;
    Ok(data_response(event_json(&state, id).await?))
}

async fn delete_event(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "events:write").await?;
    let id = parse_uuid(&raw, "Invalid event ID")?;
    let current = event_json(&state, id).await?;
    let calendar_id = parse_uuid(
        current["calendarId"]
            .as_str()
            .ok_or_else(ApiError::internal)?,
        "Invalid calendar reference",
    )?;
    let role =
        assert_calendar_role(&state, calendar_id, identity.user_id, &["owner", "editor"]).await?;
    let event_organizer = current["organizerId"]
        .as_str()
        .and_then(|value| Uuid::parse_str(value).ok());
    if current["visibility"].as_str() == Some("private")
        && role != "owner"
        && event_organizer != Some(identity.user_id)
    {
        return Err(ApiError::not_found("Event not found", "EVENT_NOT_FOUND"));
    }
    let mut tx = state.db.begin().await?;
    let payload = json!({
        "title": current["title"], "description": current["description"], "location": current["location"],
        "startsAt": current["startsAt"], "endsAt": current["endsAt"], "timezone": current["timezone"],
        "organizerName": identity.name,
        "calendarUrl": format!("{}/calendar", state.config.calendar_web_base_url),
        "meetingUrl": current["conferenceUrl"].as_str().unwrap_or("")
    });
    mailer::enqueue_for_attendees(
        &mut tx,
        identity.user_id,
        id,
        "event_cancelled",
        &Uuid::new_v4().to_string(),
        payload,
        0,
    )
    .await?;
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "event.cancelled",
        json!({"eventId":id,"calendarId":calendar_id}),
    )
    .await?;
    sqlx::query("DELETE FROM calendar_events WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(empty_response())
}

// ---------- Transactional email delivery ----------
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailDeliveriesQuery {
    limit: Option<i64>,
}

async fn resend_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    let inserted = mailer::process_resend_webhook(&state, &headers, &body).await?;
    Ok((
        StatusCode::OK,
        Json(json!({"received": true, "duplicate": !inserted})),
    )
        .into_response())
}

async fn test_email(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    auth::user_only(&identity)?;
    if state.mailer.is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "EMAIL_NOT_CONFIGURED",
            "Transactional email is not configured on this deployment. Configure a Resend sending-only API key and verified sender domain first.",
        ));
    }
    let mut tx = state.db.begin().await?;
    // Serialize test-email rate checks per account to avoid concurrent requests
    // bypassing the limit. The recipient is always the authenticated profile email.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(identity.user_id.to_string())
        .execute(&mut *tx)
        .await?;
    let recent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM email_outbox WHERE owner_id=$1 AND template_key='email_test' AND created_at>now()-interval '10 minutes'"
    ).bind(identity.user_id).fetch_one(&mut *tx).await?;
    if recent >= 3 {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "EMAIL_TEST_RATE_LIMITED",
            "You can request up to three test emails every ten minutes.",
        ));
    }
    let delivery_id =
        mailer::enqueue_test_email(&mut tx, identity.user_id, &identity.email, &identity.name)
            .await?;
    tx.commit().await?;
    Ok((
        StatusCode::ACCEPTED,
        envelope(json!({
            "queued": true,
            "deliveryId": delivery_id,
            "recipient": identity.email,
            "message": "A test message has been queued for your DefComm account email address."
        })),
    )
        .into_response())
}

async fn list_email_deliveries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<EmailDeliveriesQuery>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "email:read").await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let values: SqlJson<Value> = sqlx::query_scalar(
        "SELECT COALESCE(json_agg(x.item ORDER BY x.created_at DESC),'[]'::json) FROM ( \
           SELECT created_at,json_build_object( \
             'id',id,'eventId',event_id,'recipientEmail',recipient_email,'recipientName',recipient_name, \
             'template',template_key,'status',status,'attempts',attempts,'providerMessageId',provider_message_id,'providerStatus',provider_status,'providerDeliveredAt',provider_delivered_at,'providerFailureReason',provider_failure_reason,'outcomeUncertain',outcome_uncertain,'lastError',last_error, \
             'sentAt',sent_at,'createdAt',created_at \
           ) AS item FROM email_outbox WHERE owner_id=$1 ORDER BY created_at DESC LIMIT $2 \
         ) x"
    ).bind(identity.user_id).bind(limit).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}

async fn retry_email_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "email:manage").await?;
    auth::user_only(&identity)?;
    let id = parse_uuid(&raw, "Invalid email delivery ID")?;
    let retry_key = format!("email-manual-retry:{}", Uuid::new_v4());
    let row = sqlx::query(
        "UPDATE email_outbox SET idempotency_key=$3,status='pending',attempts=0,next_attempt_at=now(),locked_until=NULL,last_error=NULL,updated_at=now() \
         WHERE id=$1 AND owner_id=$2 AND status='dead' AND outcome_uncertain=false \
         RETURNING id"
    ).bind(id).bind(identity.user_id).bind(retry_key).fetch_optional(&state.db).await?;
    if row.is_none() {
        return Err(ApiError::conflict(
            "Only definitively rejected deliveries can be retried. An uncertain delivery may already have been accepted by Resend and must be reconciled before another send.",
            "EMAIL_DELIVERY_NOT_RETRYABLE",
        ));
    }
    Ok(data_response(json!({"queued":true,"deliveryId":id})))
}

// ---------- Public calendars and availability ----------
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublicEventsQuery {
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}
async fn get_public_calendar(
    State(state): State<AppState>,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&raw, "Public calendar not found")
        .map_err(|_| ApiError::not_found("Public calendar not found", "CALENDAR_NOT_FOUND"))?;
    let value:SqlJson<Value>=sqlx::query_scalar("SELECT json_build_object('id',id,'name',name,'description',description,'timezone',timezone,'color',color,'created_at',created_at) FROM calendars WHERE id=$1 AND visibility='public'").bind(id).fetch_optional(&state.db).await?.ok_or_else(||ApiError::not_found("Public calendar not found","CALENDAR_NOT_FOUND"))?;
    Ok(data_response(value.0))
}
async fn list_public_events(
    State(state): State<AppState>,
    Path(raw): Path<String>,
    Query(query): Query<PublicEventsQuery>,
) -> Result<Response, ApiError> {
    let id = parse_uuid(&raw, "Invalid calendar ID").map_err(|_| {
        ApiError::bad(
            "A valid calendar ID is required",
            "INVALID_PUBLIC_CALENDAR_QUERY",
        )
    })?;
    if query.to <= query.from || query.to - query.from > chrono::Duration::days(93) {
        return Err(ApiError::bad(
            "A valid date range of up to 93 days is required",
            "INVALID_PUBLIC_CALENDAR_QUERY",
        ));
    }
    let value:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('id',e.id,'calendarId',e.calendar_id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'allDay',e.all_day,'status',e.status,'visibility',e.visibility) ORDER BY e.starts_at),'[]'::json) FROM calendar_events e JOIN calendars c ON c.id=e.calendar_id WHERE c.id=$1 AND c.visibility='public' AND e.visibility<>'private' AND e.status<>'cancelled' AND e.starts_at<$3 AND e.ends_at>$2")
        .bind(id).bind(query.from).bind(query.to).fetch_one(&state.db).await?;
    Ok(data_response(value.0))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FreeBusyInput {
    calendar_ids: Vec<Uuid>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
}
async fn freebusy(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<FreeBusyInput>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "availability:read").await?;
    if input.calendar_ids.is_empty() || input.calendar_ids.len() > 100 || input.to <= input.from {
        return Err(ApiError::bad(
            "Calendar IDs and date range are invalid",
            "INVALID_FREEBUSY_QUERY",
        ));
    }
    let accessible:Vec<Uuid>=sqlx::query_scalar("SELECT c.id FROM calendars c LEFT JOIN calendar_members cm ON cm.calendar_id=c.id AND cm.user_id=$1 WHERE (c.owner_id=$1 OR cm.user_id=$1) AND c.id=ANY($2)")
        .bind(identity.user_id).bind(&input.calendar_ids).fetch_all(&state.db).await?;
    if accessible.len() != input.calendar_ids.len() {
        return Err(ApiError::forbidden(
            "One or more calendars are not accessible",
        ));
    }
    let busy:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('calendarId',calendar_id,'startsAt',starts_at,'endsAt',ends_at,'status',status) ORDER BY starts_at),'[]'::json) FROM calendar_events WHERE calendar_id=ANY($1) AND status<>'cancelled' AND starts_at<$3 AND ends_at>$2")
        .bind(&accessible).bind(input.from).bind(input.to).fetch_one(&state.db).await?;
    Ok(data_response(
        json!({"from":input.from,"to":input.to,"busy":busy.0}),
    ))
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AvailabilityRule {
    weekday: i16,
    start_time: String,
    end_time: String,
    timezone: Option<String>,
    is_active: Option<bool>,
}
#[derive(Deserialize)]
struct AvailabilityRulesInput {
    rules: Vec<AvailabilityRule>,
}
async fn get_availability_rules(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "availability:read").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner", "editor", "viewer"]).await?;
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('id',id,'weekday',weekday,'startTime',start_time,'endTime',end_time,'timezone',timezone,'isActive',is_active) ORDER BY weekday,start_time),'[]'::json) FROM availability_rules WHERE calendar_id=$1").bind(id).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
async fn put_availability_rules(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
    Json(input): Json<AvailabilityRulesInput>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "availability:write").await?;
    let id = parse_uuid(&raw, "Invalid calendar ID")?;
    assert_calendar_role(&state, id, identity.user_id, &["owner", "editor"]).await?;
    if input.rules.len() > 70 {
        return Err(ApiError::bad(
            "A maximum of 70 availability rules is allowed",
            "VALIDATION_ERROR",
        ));
    }
    for r in &input.rules {
        let start = NaiveTime::parse_from_str(&r.start_time, "%H:%M")
            .map_err(|_| ApiError::bad("Invalid availability start time", "VALIDATION_ERROR"))?;
        let end = NaiveTime::parse_from_str(&r.end_time, "%H:%M")
            .map_err(|_| ApiError::bad("Invalid availability end time", "VALIDATION_ERROR"))?;
        if !(0..=6).contains(&r.weekday)
            || end <= start
            || r.timezone.as_deref().unwrap_or("UTC").is_empty()
        {
            return Err(ApiError::bad(
                "Availability rule is invalid",
                "INVALID_AVAILABILITY_RANGE",
            ));
        }
    }
    let mut tx = state.db.begin().await?;
    sqlx::query("DELETE FROM availability_rules WHERE calendar_id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for r in &input.rules {
        sqlx::query("INSERT INTO availability_rules(calendar_id,weekday,start_time,end_time,timezone,is_active) VALUES($1,$2,$3,$4,$5,$6)")
        .bind(id).bind(r.weekday).bind(&r.start_time).bind(&r.end_time).bind(r.timezone.as_deref().unwrap_or("UTC")).bind(r.is_active.unwrap_or(true)).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(data_response(json!({"saved":input.rules.len()})))
}

// ---------- Developer keys and webhooks ----------
const API_SCOPES: [&str; 9] = [
    "calendar:read",
    "calendar:write",
    "events:read",
    "events:write",
    "availability:read",
    "availability:write",
    "webhooks:manage",
    "email:read",
    "email:manage",
];
const WEBHOOK_EVENTS: [&str; 9] = [
    "calendar.created",
    "calendar.updated",
    "event.created",
    "event.updated",
    "event.cancelled",
    "event.meeting_ready",
    "calendar.member_joined",
    "calendar.invitation_declined",
    "event.attendee_responded",
];
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateKeyInput {
    name: String,
    scopes: Vec<String>,
    expires_at: Option<DateTime<Utc>>,
}
async fn create_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateKeyInput>,
) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    auth::user_only(&identity)?;
    if input.name.trim().is_empty()
        || input.name.len() > 100
        || input.scopes.is_empty()
        || input
            .scopes
            .iter()
            .any(|s| !API_SCOPES.contains(&s.as_str()))
    {
        return Err(ApiError::bad(
            "API key name or scopes are invalid",
            "VALIDATION_ERROR",
        ));
    }
    let secret = auth::new_api_key();
    let row=sqlx::query("INSERT INTO api_keys(owner_id,name,key_prefix,key_hash,scopes,expires_at) VALUES($1,$2,$3,$4,$5,$6) RETURNING id,name,key_prefix,scopes,expires_at,created_at")
        .bind(identity.user_id).bind(input.name.trim()).bind(&secret[..16]).bind(auth::sha256(&secret)).bind(&input.scopes).bind(input.expires_at).fetch_one(&state.db).await?;
    let value = json!({"id":row.try_get::<Uuid,_>("id").map_err(|_|ApiError::internal())?,"name":row.try_get::<String,_>("name").map_err(|_|ApiError::internal())?,"key_prefix":row.try_get::<String,_>("key_prefix").map_err(|_|ApiError::internal())?,"scopes":row.try_get::<Vec<String>,_>("scopes").map_err(|_|ApiError::internal())?,"expires_at":row.try_get::<Option<DateTime<Utc>>,_>("expires_at").map_err(|_|ApiError::internal())?,"created_at":row.try_get::<DateTime<Utc>,_>("created_at").map_err(|_|ApiError::internal())?,"secret":secret,"warning":"Copy this key now. It cannot be retrieved again."});
    Ok((StatusCode::CREATED, envelope(value)).into_response())
}
async fn list_api_keys(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    auth::user_only(&identity)?;
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('id',id,'name',name,'key_prefix',key_prefix,'scopes',scopes,'last_used_at',last_used_at,'expires_at',expires_at,'created_at',created_at) ORDER BY created_at DESC),'[]'::json) FROM api_keys WHERE owner_id=$1 AND revoked_at IS NULL")
        .bind(identity.user_id).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
async fn revoke_api_key(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    auth::user_only(&identity)?;
    let id = parse_uuid(&raw, "Invalid API key ID")?;
    sqlx::query(
        "UPDATE api_keys SET revoked_at=now() WHERE id=$1 AND owner_id=$2 AND revoked_at IS NULL",
    )
    .bind(id)
    .bind(identity.user_id)
    .execute(&state.db)
    .await?;
    Ok(empty_response())
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateWebhookInput {
    url: String,
    event_types: Vec<String>,
}
async fn create_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<CreateWebhookInput>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "webhooks:manage").await?;
    if input.event_types.is_empty()
        || input
            .event_types
            .iter()
            .any(|e| !WEBHOOK_EVENTS.contains(&e.as_str()))
    {
        return Err(ApiError::bad(
            "Webhook event types are invalid",
            "VALIDATION_ERROR",
        ));
    }
    let url = webhooks::validate_webhook_url(&input.url, state.config.environment == "production")?;
    let secret = auth::random_token("whsec_", 32);
    let (ciphertext, iv, tag) = webhooks::encrypt_secret(&secret, &state.config)?;
    let row=sqlx::query("INSERT INTO webhook_endpoints(owner_id,url,event_types,secret_ciphertext,secret_iv,secret_tag) VALUES($1,$2,$3,$4,$5,$6) RETURNING id,url,event_types,is_active,created_at")
        .bind(identity.user_id).bind(url).bind(&input.event_types).bind(ciphertext).bind(iv).bind(tag).fetch_one(&state.db).await?;
    let result = json!({"id":row.try_get::<Uuid,_>("id").map_err(|_|ApiError::internal())?,"url":row.try_get::<String,_>("url").map_err(|_|ApiError::internal())?,"eventTypes":row.try_get::<Vec<String>,_>("event_types").map_err(|_|ApiError::internal())?,"isActive":row.try_get::<bool,_>("is_active").map_err(|_|ApiError::internal())?,"createdAt":row.try_get::<DateTime<Utc>,_>("created_at").map_err(|_|ApiError::internal())?,"signingSecret":secret,"warning":"The signing secret is shown only once. Store it securely."});
    Ok((StatusCode::CREATED, envelope(result)).into_response())
}
async fn list_webhooks(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "webhooks:manage").await?;
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('id',id,'url',url,'eventTypes',event_types,'isActive',is_active,'createdAt',created_at) ORDER BY created_at DESC),'[]'::json) FROM webhook_endpoints WHERE owner_id=$1").bind(identity.user_id).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
async fn delete_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "webhooks:manage").await?;
    let id = parse_uuid(&raw, "Invalid webhook ID")?;
    sqlx::query("DELETE FROM webhook_endpoints WHERE id=$1 AND owner_id=$2")
        .bind(id)
        .bind(identity.user_id)
        .execute(&state.db)
        .await?;
    Ok(empty_response())
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeliveryQuery {
    endpoint_id: Option<Uuid>,
    limit: Option<i64>,
}
async fn list_webhook_deliveries(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<DeliveryQuery>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "webhooks:manage").await?;
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(x.delivery ORDER BY x.created_at DESC),'[]'::json) FROM (SELECT d.created_at,json_build_object('id',d.id,'endpointId',d.endpoint_id,'eventType',d.event_type,'status',d.status,'attempts',d.attempts,'lastStatusCode',d.last_status_code,'lastError',d.last_error,'deliveredAt',d.delivered_at,'createdAt',d.created_at) AS delivery FROM webhook_deliveries d JOIN webhook_endpoints e ON e.id=d.endpoint_id WHERE e.owner_id=$1 AND ($2::uuid IS NULL OR e.id=$2) ORDER BY d.created_at DESC LIMIT $3)x")
        .bind(identity.user_id).bind(query.endpoint_id).bind(limit).fetch_one(&state.db).await?;
    Ok(data_response(values.0))
}
async fn retry_webhook_delivery(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(raw): Path<String>,
) -> Result<Response, ApiError> {
    let identity = require_scope(&headers, &state, "webhooks:manage").await?;
    let id = parse_uuid(&raw, "Invalid delivery ID")?;
    let row=sqlx::query("UPDATE webhook_deliveries d SET status='pending',attempts=0,next_attempt_at=now(),last_error=NULL,last_status_code=NULL FROM webhook_endpoints e WHERE d.endpoint_id=e.id AND e.owner_id=$1 AND d.id=$2 AND d.status='dead' RETURNING d.id")
        .bind(identity.user_id).bind(id).fetch_optional(&state.db).await?;
    if row.is_none() {
        return Err(ApiError::conflict(
            "Only dead deliveries can be manually retried",
            "DELIVERY_NOT_RETRYABLE",
        ));
    }
    Ok(data_response(json!({"queued":true,"deliveryId":id})))
}
