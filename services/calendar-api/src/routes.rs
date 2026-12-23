use crate::{
    AppState,
    auth::{self, AuthKind, Identity},
    errors::{ApiError, envelope},
    meet, webhooks,
};
use axum::{
    Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use chrono::{DateTime, NaiveTime, Utc};
use password_hash::{PasswordHasher, PasswordVerifier};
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
        .route("/v1/auth/refresh", post(refresh))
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
        .route(
            "/v1/calendars/{id}/availability-rules",
            get(get_availability_rules).put(put_availability_rules),
        )
        .route("/v1/events", get(list_events).post(create_event))
        .route(
            "/v1/events/{id}",
            get(get_event).patch(update_event).delete(delete_event),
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

// ---------- Authentication ----------
#[derive(Deserialize)]
struct RegisterInput {
    name: String,
    email: String,
    password: String,
}
#[derive(Deserialize)]
struct LoginInput {
    email: String,
    password: String,
}

async fn create_session(
    state: &AppState,
    user_id: Uuid,
    email: &str,
) -> Result<(String, String), ApiError> {
    let refresh = auth::random_token("dcr_", 48);
    sqlx::query("INSERT INTO refresh_tokens(user_id,token_hash,expires_at) VALUES($1,$2,now()+interval '30 days')")
        .bind(user_id).bind(auth::sha256(&refresh)).execute(&state.db).await?;
    let access = auth::issue_access_token(user_id, email, &state.config)?;
    Ok((access, refresh))
}
async fn register(
    State(state): State<AppState>,
    Json(input): Json<RegisterInput>,
) -> Result<Response, ApiError> {
    let name = input.name.trim();
    let email = input.email.trim().to_lowercase();
    if name.chars().count() < 2
        || name.chars().count() > 100
        || !validate_email(&email)
        || !(10..=128).contains(&input.password.len())
    {
        return Err(ApiError::bad(
            "Name, email or password does not meet the required format",
            "VALIDATION_ERROR",
        ));
    }
    let salt = password_hash::SaltString::generate(&mut rand::rngs::OsRng);
    let password_hash = argon2::Argon2::default()
        .hash_password(input.password.as_bytes(), &salt)
        .map_err(|_| ApiError::internal())?
        .to_string();
    let mut tx = state.db.begin().await?;
    let created = sqlx::query(
        "INSERT INTO users(name,email,password_hash) VALUES($1,$2,$3) RETURNING id,name,email",
    )
    .bind(name)
    .bind(&email)
    .bind(password_hash)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| {
        if let sqlx::Error::Database(db) = &e {
            if db.code().as_deref() == Some("23505") {
                return ApiError::conflict(
                    "An account with this email already exists",
                    "EMAIL_IN_USE",
                );
            }
        }
        ApiError::from(e)
    })?;
    let user_id: Uuid = created.try_get("id").map_err(|_| ApiError::internal())?;
    let user_name: String = created.try_get("name").map_err(|_| ApiError::internal())?;
    let user_email: String = created.try_get("email").map_err(|_| ApiError::internal())?;
    let calendar_id: Uuid = sqlx::query_scalar("INSERT INTO calendars(owner_id,name,timezone,is_default) VALUES($1,'My Calendar','UTC',true) RETURNING id")
        .bind(user_id).fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO calendar_members(calendar_id,user_id,role) VALUES($1,$2,'owner')")
        .bind(calendar_id)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let (access, refresh) = create_session(&state, user_id, &user_email).await?;
    let mut response =
        data_response(json!({"user":{"id":user_id,"name":user_name,"email":user_email}}));
    response = auth::attach_session_cookies(response, &access, &refresh, &state.config);
    *response.status_mut() = StatusCode::CREATED;
    Ok(response)
}
async fn login(
    State(state): State<AppState>,
    Json(input): Json<LoginInput>,
) -> Result<Response, ApiError> {
    let email = input.email.trim().to_lowercase();
    if !validate_email(&email) || input.password.is_empty() {
        return Err(ApiError::bad(
            "A valid email and password are required",
            "VALIDATION_ERROR",
        ));
    }
    let row = sqlx::query("SELECT id,name,email,password_hash FROM users WHERE email=$1 LIMIT 1")
        .bind(&email)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::unauth("Email or password is incorrect"))?;
    let hash: String = row
        .try_get("password_hash")
        .map_err(|_| ApiError::internal())?;
    let parsed = password_hash::PasswordHash::new(&hash).map_err(|_| ApiError::internal())?;
    if argon2::Argon2::default()
        .verify_password(input.password.as_bytes(), &parsed)
        .is_err()
    {
        return Err(ApiError::unauth("Email or password is incorrect"));
    }
    let id: Uuid = row.try_get("id").map_err(|_| ApiError::internal())?;
    let name: String = row.try_get("name").map_err(|_| ApiError::internal())?;
    let email: String = row.try_get("email").map_err(|_| ApiError::internal())?;
    let (access, refresh) = create_session(&state, id, &email).await?;
    let mut response = data_response(json!({"user":{"id":id,"name":name,"email":email}}));
    response = auth::attach_session_cookies(response, &access, &refresh, &state.config);
    Ok(response)
}
async fn refresh(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let old_token = auth::refresh_cookie(&headers)
        .ok_or_else(|| ApiError::unauth("Refresh session missing"))?;
    let old_hash = auth::sha256(&old_token);
    let mut tx = state.db.begin().await?;
    let row = sqlx::query("SELECT rt.id,rt.user_id,u.name,u.email FROM refresh_tokens rt JOIN users u ON u.id=rt.user_id WHERE rt.token_hash=$1 AND rt.revoked_at IS NULL AND rt.expires_at>now() FOR UPDATE")
        .bind(old_hash).fetch_optional(&mut *tx).await?.ok_or_else(|| ApiError::unauth("Refresh session expired"))?;
    let token_id: Uuid = row.try_get("id").map_err(|_| ApiError::internal())?;
    let user_id: Uuid = row.try_get("user_id").map_err(|_| ApiError::internal())?;
    let name: String = row.try_get("name").map_err(|_| ApiError::internal())?;
    let email: String = row.try_get("email").map_err(|_| ApiError::internal())?;
    sqlx::query("UPDATE refresh_tokens SET revoked_at=now() WHERE id=$1")
        .bind(token_id)
        .execute(&mut *tx)
        .await?;
    let new_refresh = auth::random_token("dcr_", 48);
    sqlx::query("INSERT INTO refresh_tokens(user_id,token_hash,expires_at) VALUES($1,$2,now()+interval '30 days')")
        .bind(user_id).bind(auth::sha256(&new_refresh)).execute(&mut *tx).await?;
    tx.commit().await?;
    let access = auth::issue_access_token(user_id, &email, &state.config)?;
    let mut response = data_response(json!({"user":{"id":user_id,"name":name,"email":email}}));
    response = auth::attach_session_cookies(response, &access, &new_refresh, &state.config);
    Ok(response)
}
async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    if let Some(token) = auth::refresh_cookie(&headers) {
        sqlx::query(
            "UPDATE refresh_tokens SET revoked_at=now() WHERE token_hash=$1 AND revoked_at IS NULL",
        )
        .bind(auth::sha256(&token))
        .execute(&state.db)
        .await?;
    }
    let mut response = data_response(json!({"loggedOut":true}));
    response = auth::clear_session_cookies(response, &state.config);
    Ok(response)
}
async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let identity = auth::authenticate(&headers, &state).await?;
    let row = sqlx::query("SELECT id,name,email,created_at FROM users WHERE id=$1")
        .bind(identity.user_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| ApiError::unauth("Account no longer exists"))?;
    let value = json!({"id":row.try_get::<Uuid,_>("id").map_err(|_|ApiError::internal())?,"name":row.try_get::<String,_>("name").map_err(|_|ApiError::internal())?,"email":row.try_get::<String,_>("email").map_err(|_|ApiError::internal())?,"created_at":row.try_get::<DateTime<Utc>,_>("created_at").map_err(|_|ApiError::internal())?});
    Ok(data_response(value))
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
    let values:SqlJson<Value>=sqlx::query_scalar("SELECT COALESCE(json_agg(json_build_object('id',u.id,'name',u.name,'email',u.email,'role',cm.role,'created_at',cm.created_at) ORDER BY cm.created_at),'[]'::json) FROM calendar_members cm JOIN users u ON u.id=cm.user_id WHERE cm.calendar_id=$1").bind(id).fetch_one(&state.db).await?;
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
    let user_id: Uuid = sqlx::query_scalar("SELECT id FROM users WHERE email=$1")
        .bind(email)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(|| {
            ApiError::not_found(
                "User must create a DefComm Calendar account before being added",
                "USER_NOT_FOUND",
            )
        })?;
    if user_id == identity.user_id {
        return Err(ApiError::conflict(
            "The calendar owner already has owner access",
            "OWNER_ALREADY_MEMBER",
        ));
    }
    let row=sqlx::query("INSERT INTO calendar_members(calendar_id,user_id,role) VALUES($1,$2,$3::calendar_role) ON CONFLICT(calendar_id,user_id) DO UPDATE SET role=EXCLUDED.role RETURNING calendar_id,user_id,role")
        .bind(id).bind(user_id).bind(role).fetch_one(&state.db).await?;
    Ok((StatusCode::CREATED,envelope(json!({"calendar_id":row.try_get::<Uuid,_>("calendar_id").map_err(|_|ApiError::internal())?,"user_id":row.try_get::<Uuid,_>("user_id").map_err(|_|ApiError::internal())?,"role":row.try_get::<String,_>("role").map_err(|_|ApiError::internal())?}))).into_response())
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
        "SELECT json_build_object('id',e.id,'calendarId',e.calendar_id,'organizerId',e.organizer_id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'allDay',e.all_day,'recurrenceRule',e.recurrence_rule,'status',e.status,'visibility',e.visibility,'conferenceProvider',e.conference_provider,'conferenceUrl',e.conference_url,'createdAt',e.created_at,'updatedAt',e.updated_at,'attendees',COALESCE((SELECT json_agg(json_build_object('id',a.id,'email',a.email,'name',a.name,'response',a.response,'optional',a.is_optional)) FROM event_attendees a WHERE a.event_id=e.id),'[]'::json)) FROM calendar_events e WHERE e.id=$1"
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
    if visible.is_empty() {
        return Ok(data_response(Vec::<Value>::new()));
    }
    let values:SqlJson<Value>=sqlx::query_scalar(
        "SELECT COALESCE(json_agg(x.event ORDER BY x.starts_at),'[]'::json) FROM (SELECT e.starts_at,json_build_object('id',e.id,'calendarId',e.calendar_id,'organizerId',e.organizer_id,'title',e.title,'description',e.description,'location',e.location,'startsAt',e.starts_at,'endsAt',e.ends_at,'timezone',e.timezone,'allDay',e.all_day,'recurrenceRule',e.recurrence_rule,'status',e.status,'visibility',e.visibility,'conferenceProvider',e.conference_provider,'conferenceUrl',e.conference_url,'createdAt',e.created_at,'updatedAt',e.updated_at,'attendees',COALESCE((SELECT json_agg(json_build_object('id',a.id,'email',a.email,'name',a.name,'response',a.response,'optional',a.is_optional)) FROM event_attendees a WHERE a.event_id=e.id),'[]'::json)) AS event FROM calendar_events e WHERE e.calendar_id=ANY($1) AND e.status<>'cancelled' AND ($2::timestamptz IS NULL OR e.ends_at >= $2) AND ($3::timestamptz IS NULL OR e.starts_at < $3) ORDER BY e.starts_at LIMIT 2000) x"
    ).bind(visible).bind(query.from).bind(query.to).fetch_one(&state.db).await?;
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
    let conference = if input.create_meet_link {
        Some(meet::create_room(&state, &input.title).await?)
    } else {
        None
    };
    let mut tx = state.db.begin().await?;
    let id:Uuid=sqlx::query_scalar("INSERT INTO calendar_events(calendar_id,organizer_id,title,description,location,starts_at,ends_at,timezone,all_day,recurrence_rule,status,visibility,conference_provider,conference_url) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::event_status,$12,$13,$14) RETURNING id")
        .bind(input.calendar_id).bind(identity.user_id).bind(input.title.trim()).bind(input.description).bind(input.location).bind(input.starts_at).bind(input.ends_at).bind(timezone).bind(input.all_day).bind(input.recurrence_rule).bind(status).bind(visibility).bind(conference.as_ref().map(|c|c.0.as_str())).bind(conference.as_ref().map(|c|c.1.as_str())).fetch_one(&mut *tx).await?;
    for attendee in input.attendees {
        sqlx::query("INSERT INTO event_attendees(event_id,email,name,is_optional) VALUES($1,$2,$3,$4) ON CONFLICT(event_id,email) DO NOTHING").bind(id).bind(attendee.email.trim().to_lowercase()).bind(attendee.name).bind(attendee.optional).execute(&mut *tx).await?;
    }
    webhooks::enqueue(
        &mut tx,
        identity.user_id,
        "event.created",
        json!({"eventId":id,"calendarId":input.calendar_id}),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, envelope(event_json(&state, id).await?)).into_response())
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
    assert_calendar_role(
        &state,
        calendar_id,
        identity.user_id,
        &["owner", "editor", "viewer"],
    )
    .await?;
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
    assert_calendar_role(&state, calendar_id, identity.user_id, &["owner", "editor"]).await?;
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
        || timezone.is_empty()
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
        .bind(id).bind(title.trim()).bind(description).bind(location).bind(starts).bind(ends).bind(timezone).bind(all_day).bind(recurrence).bind(&status).bind(&visibility).execute(&mut *tx).await?;
    if let Some(attendees) = input.attendees {
        if attendees.len() > 200 || attendees.iter().any(|a| !validate_email(&a.email)) {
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
            sqlx::query("INSERT INTO event_attendees(event_id,email,name,is_optional) VALUES($1,$2,$3,$4) ON CONFLICT(event_id,email) DO NOTHING").bind(id).bind(attendee.email.trim().to_lowercase()).bind(attendee.name).bind(attendee.optional).execute(&mut *tx).await?;
        }
    }
    let event_type = if status == "cancelled" {
        "event.cancelled"
    } else {
        "event.updated"
    };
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
    assert_calendar_role(&state, calendar_id, identity.user_id, &["owner", "editor"]).await?;
    let mut tx = state.db.begin().await?;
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
const API_SCOPES: [&str; 7] = [
    "calendar:read",
    "calendar:write",
    "events:read",
    "events:write",
    "availability:read",
    "availability:write",
    "webhooks:manage",
];
const WEBHOOK_EVENTS: [&str; 5] = [
    "calendar.created",
    "calendar.updated",
    "event.created",
    "event.updated",
    "event.cancelled",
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
